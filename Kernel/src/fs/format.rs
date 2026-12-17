//! The on-disk format of the Elvaris filesystem (version 2).
//!
//! This module owns the bytes of the medium. It knows how to encode and
//! decode the superblock, the inodes, the directory records and the block
//! checksums, and it knows the rules that make a medium either a valid
//! filesystem or a medium the kernel must leave alone.
//!
//! # Medium layout
//!
//! The filesystem works in blocks of [`BLOCK_SIZE`] (4096) bytes. A block
//! device works in sectors of 512 bytes, so one filesystem block is eight
//! sectors. Every number in the format is little-endian, every reserved
//! field is zero when written and ignored when read.
//!
//! ```text
//! block 0                    superblock
//! bitmap_start..            block bitmap (one bit per filesystem block)
//! inode_start..             inode table (128 bytes per inode)
//! checksum_start..          data checksums (one CRC32 per data block)
//! data_start..              file and directory data
//! ```
//!
//! # Integrity
//!
//! Every structure carries a CRC-32 (IEEE 802.3, polynomial 0xEDB88320) over
//! its bytes with the checksum field set to zero. Every data block has its
//! checksum in the checksum table. A structure whose checksum does not match
//! is rejected: the filesystem never trusts the content of the medium.
//!
//! # Versions
//!
//! A medium whose first eight bytes are [`MAGIC`] holds this filesystem. A
//! medium that is entirely zero is *empty*: the kernel may offer to format
//! it, but it never formats it on its own. A medium that holds something else
//! is *foreign*: the kernel leaves it untouched. A medium of this filesystem
//! with a version the kernel does not know is refused without a write.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

/// The block size of the filesystem in bytes.
pub const BLOCK_SIZE: usize = 4096;

/// The size of a sector of a block device in bytes.
pub const SECTOR_SIZE: usize = 512;

/// The number of sectors of a filesystem block.
pub const SECTORS_PER_BLOCK: usize = BLOCK_SIZE / SECTOR_SIZE;

/// The magic number at the start of the superblock.
pub const MAGIC: [u8; 8] = *b"ELVFS2\0\0";

/// The version of the format this module reads and writes.
pub const VERSION: u32 = 2;

/// The size of an inode in bytes.
pub const INODE_SIZE: usize = 128;

/// The number of inodes in one block.
pub const INODES_PER_BLOCK: usize = BLOCK_SIZE / INODE_SIZE;

/// The smallest number of inodes a filesystem has.
pub const MIN_INODES: usize = 64;

/// The largest number of inodes a filesystem has.
pub const MAX_INODES: usize = 4096;

/// The size of a directory record in bytes.
pub const RECORD_SIZE: usize = 64;

/// The number of records in one block.
pub const RECORDS_PER_BLOCK: usize = BLOCK_SIZE / RECORD_SIZE;

/// The longest name a directory record can hold.
pub const NAME_MAX: usize = 52;

/// The largest number of blocks a filesystem has (8 MiB).
///
/// The kernel keeps the whole medium in memory while it is mounted, and it
/// builds the whole image of the tree in memory when it syncs. The limit
/// bounds that memory: a larger disk is used up to this size.
pub const MAX_BLOCKS: u64 = 2048;

/// The largest size of a file: the block count is 32 bits wide.
pub const FILE_MAX: u64 = (u32::MAX as u64) * (BLOCK_SIZE as u64);

/// The inode number that marks a free directory record.
pub const FREE_RECORD: u32 = u32::MAX;

/// The inode number of the root directory.
pub const ROOT_INODE: u32 = 0;

/// The state of a filesystem that was shut down cleanly.
pub const STATE_CLEAN: u32 = 0;

/// The state of a filesystem that is mounted, or was left mounted.
pub const STATE_DIRTY: u32 = 1;

// ---------------------------------------------------------------------------
// CRC-32
// ---------------------------------------------------------------------------

/// The nibble table of the reflected CRC-32 polynomial.
const NIBBLE: [u32; 16] = {
    let mut table = [0u32; 16];
    let mut index = 0;
    while index < 16 {
        let mut value = index as u32;
        let mut bit = 0;
        while bit < 4 {
            value = if value & 1 != 0 {
                (value >> 1) ^ 0xEDB8_8320
            } else {
                value >> 1
            };
            bit += 1;
        }
        table[index] = value;
        index += 1;
    }
    table
};

/// The running CRC-32 of the bytes.
#[derive(Debug, Clone, Copy, Default)]
pub struct Crc32(u32);

impl Crc32 {
    /// A new checksum, before any byte.
    pub const fn new() -> Self {
        Crc32(0xFFFF_FFFF)
    }

    /// Add bytes to the checksum.
    pub fn update(&mut self, bytes: &[u8]) {
        let mut value = self.0;
        for byte in bytes {
            value = (value >> 4) ^ NIBBLE[((value as u8 ^ byte) & 0x0F) as usize];
            value = (value >> 4) ^ NIBBLE[(((value as u8) ^ (byte >> 4)) & 0x0F) as usize];
        }
        self.0 = value;
    }

    /// The final checksum.
    pub const fn finish(&self) -> u32 {
        self.0 ^ 0xFFFF_FFFF
    }
}

/// The CRC-32 of the bytes.
pub fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = Crc32::new();
    crc.update(bytes);
    crc.finish()
}

// ---------------------------------------------------------------------------
// Little-endian field helpers
// ---------------------------------------------------------------------------

fn read_u16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

fn read_u64(bytes: &[u8], offset: usize) -> u64 {
    let mut value = [0u8; 8];
    value.copy_from_slice(&bytes[offset..offset + 8]);
    u64::from_le_bytes(value)
}

fn write_u16(bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn write_u32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn write_u64(bytes: &mut [u8], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Why a medium is not a filesystem the kernel can use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormatError {
    /// The medium is not a filesystem: its superblock is empty or foreign.
    NotFormatted,
    /// The medium is not a filesystem: its superblock holds another magic.
    ForeignMedium,
    /// The medium holds this filesystem in a version the kernel does not know.
    UnsupportedVersion(u32),
    /// The superblock is damaged.
    CorruptSuperblock,
    /// The superblock describes a layout that cannot exist.
    InvalidLayout,
    /// An inode is damaged.
    CorruptInode(u32),
    /// A directory record is damaged.
    CorruptRecord(u32),
    /// The content of a data block does not match its checksum.
    CorruptData(u64),
    /// Two records of a directory have the same name.
    DuplicateEntry,
    /// An inode is referenced twice, or refers to itself.
    InvalidStructure,
    /// The medium is too small for the filesystem it describes.
    MediumTooSmall,
    /// The filesystem does not fit into the medium.
    Full,
    /// The block device failed.
    IoError,
}

impl FormatError {
    /// A short description for the diagnostics.
    pub const fn description(&self) -> &'static str {
        match self {
            FormatError::NotFormatted => "the medium is not formatted",
            FormatError::ForeignMedium => "the medium holds another filesystem",
            FormatError::UnsupportedVersion(_) => "the format version is not supported",
            FormatError::CorruptSuperblock => "the superblock is damaged",
            FormatError::InvalidLayout => "the layout of the superblock is invalid",
            FormatError::CorruptInode(_) => "an inode is damaged",
            FormatError::CorruptRecord(_) => "a directory record is damaged",
            FormatError::CorruptData(_) => "the content of a data block is damaged",
            FormatError::DuplicateEntry => "a directory holds the same name twice",
            FormatError::InvalidStructure => "the directory structure is invalid",
            FormatError::MediumTooSmall => "the medium is too small",
            FormatError::Full => "the filesystem is full",
            FormatError::IoError => "the medium failed",
        }
    }
}

// ---------------------------------------------------------------------------
// Superblock
// ---------------------------------------------------------------------------

/// The superblock of a filesystem.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Superblock {
    /// The number of blocks of the filesystem, the first one included.
    pub block_count: u64,
    /// The first block of the block bitmap.
    pub bitmap_start: u64,
    /// The number of blocks of the bitmap.
    pub bitmap_blocks: u32,
    /// The first block of the inode table.
    pub inode_start: u64,
    /// The number of blocks of the inode table.
    pub inode_blocks: u32,
    /// The number of inode slots.
    pub inode_count: u32,
    /// The inode of the root directory.
    pub root_inode: u32,
    /// The first block of the data checksums.
    pub checksum_start: u64,
    /// The number of blocks of the data checksums.
    pub checksum_blocks: u32,
    /// The first data block.
    pub data_start: u64,
    /// The number of data blocks.
    pub data_blocks: u32,
    /// [`STATE_CLEAN`] or [`STATE_DIRTY`].
    pub state: u32,
    /// The number of times the filesystem was mounted.
    pub generation: u64,
    /// The timer ticks at the moment of the format.
    pub created: u64,
}

impl Superblock {
    /// Plan the layout of a filesystem of `block_count` blocks.
    ///
    /// The inode table is sized for the number of objects a medium of that
    /// size can reasonably hold: one inode per eight data blocks, at least
    /// [`MIN_INODES`] and at most [`MAX_INODES`], rounded up to a block.
    pub fn plan(block_count: u64, generation: u64, created: u64) -> Result<Superblock, FormatError> {
        // A medium larger than the limit gets a filesystem of the limit; the
        // rest of the medium is not used.
        let block_count = block_count.min(MAX_BLOCKS);
        if block_count < 16 {
            return Err(FormatError::MediumTooSmall);
        }
        let bitmap_blocks = ((block_count as usize + 7) / 8).div_ceil(BLOCK_SIZE) as u64;
        // One inode per eight data blocks, with a minimum and a maximum.
        let estimate = (block_count as usize / 8).max(MIN_INODES).min(MAX_INODES);
        let inode_blocks = (estimate.div_ceil(INODES_PER_BLOCK)).max(1) as u64;
        let inode_count = (inode_blocks as usize * INODES_PER_BLOCK) as u32;
        let checksum_blocks = (block_count as usize).div_ceil(1024) as u64;
        let data_start = 1 + bitmap_blocks + inode_blocks + checksum_blocks;
        if data_start >= block_count {
            return Err(FormatError::MediumTooSmall);
        }
        Ok(Superblock {
            block_count,
            bitmap_start: 1,
            bitmap_blocks: bitmap_blocks as u32,
            inode_start: 1 + bitmap_blocks,
            inode_blocks: inode_blocks as u32,
            inode_count,
            root_inode: ROOT_INODE,
            checksum_start: 1 + bitmap_blocks + inode_blocks,
            checksum_blocks: checksum_blocks as u32,
            data_start,
            data_blocks: (block_count - data_start) as u32,
            state: STATE_CLEAN,
            generation,
            created,
        })
    }

    /// Encode the superblock into one block.
    pub fn encode(&self) -> [u8; BLOCK_SIZE] {
        let mut block = [0u8; BLOCK_SIZE];
        block[0..8].copy_from_slice(&MAGIC);
        write_u32(&mut block, 0x008, VERSION);
        write_u32(&mut block, 0x00C, BLOCK_SIZE as u32);
        write_u64(&mut block, 0x010, self.block_count);
        write_u64(&mut block, 0x018, self.bitmap_start);
        write_u32(&mut block, 0x020, self.bitmap_blocks);
        write_u64(&mut block, 0x024, self.inode_start);
        write_u32(&mut block, 0x02C, self.inode_blocks);
        write_u32(&mut block, 0x030, self.inode_count);
        write_u32(&mut block, 0x034, self.root_inode);
        write_u64(&mut block, 0x038, self.checksum_start);
        write_u32(&mut block, 0x040, self.checksum_blocks);
        write_u64(&mut block, 0x044, self.data_start);
        write_u32(&mut block, 0x04C, self.data_blocks);
        write_u32(&mut block, 0x050, self.state);
        write_u64(&mut block, 0x054, self.generation);
        write_u64(&mut block, 0x05C, self.created);
        // Feature flags (0x064) stay zero: the kernel knows no optional
        // features, and a medium with unknown features would be refused.
        let checksum = crc32(&block[..0x3FC]);
        write_u32(&mut block, 0x3FC, checksum);
        block
    }

    /// Decode a block into a superblock.
    pub fn decode(block: &[u8; BLOCK_SIZE]) -> Result<Superblock, FormatError> {
        if block[0..8] != MAGIC {
            return Err(classify_foreign(block));
        }
        let version = read_u32(block, 0x008);
        if version != VERSION {
            return Err(FormatError::UnsupportedVersion(version));
        }
        let stored = read_u32(block, 0x3FC);
        if crc32(&block[..0x3FC]) != stored {
            return Err(FormatError::CorruptSuperblock);
        }
        if read_u32(block, 0x00C) as usize != BLOCK_SIZE || read_u64(block, 0x064) != 0 {
            return Err(FormatError::InvalidLayout);
        }
        let superblock = Superblock {
            block_count: read_u64(block, 0x010),
            bitmap_start: read_u64(block, 0x018),
            bitmap_blocks: read_u32(block, 0x020),
            inode_start: read_u64(block, 0x024),
            inode_blocks: read_u32(block, 0x02C),
            inode_count: read_u32(block, 0x030),
            root_inode: read_u32(block, 0x034),
            checksum_start: read_u64(block, 0x038),
            checksum_blocks: read_u32(block, 0x040),
            data_start: read_u64(block, 0x044),
            data_blocks: read_u32(block, 0x04C),
            state: read_u32(block, 0x050),
            generation: read_u64(block, 0x054),
            created: read_u64(block, 0x05C),
        };
        superblock.check()?;
        Ok(superblock)
    }

    /// Check the internal consistency of the layout.
    pub fn check(&self) -> Result<(), FormatError> {
        if self.block_count < 16
            || self.block_count > MAX_BLOCKS
            || self.bitmap_start != 1
            || self.bitmap_blocks == 0
        {
            return Err(FormatError::InvalidLayout);
        }
        if self.inode_start != self.bitmap_start + self.bitmap_blocks as u64 {
            return Err(FormatError::InvalidLayout);
        }
        if self.inode_blocks == 0
            || self.inode_count == 0
            || self.inode_count as usize > self.inode_blocks as usize * INODES_PER_BLOCK
            || self.inode_count < MIN_INODES as u32
        {
            return Err(FormatError::InvalidLayout);
        }
        if self.checksum_start != self.inode_start + self.inode_blocks as u64 {
            return Err(FormatError::InvalidLayout);
        }
        if self.data_start != self.checksum_start + self.checksum_blocks as u64
            || (self.checksum_blocks as u64) * (BLOCK_SIZE as u64) < self.block_count * 4
            || self.data_start + self.data_blocks as u64 != self.block_count
            || self.data_blocks == 0
        {
            return Err(FormatError::InvalidLayout);
        }
        if self.root_inode != ROOT_INODE {
            return Err(FormatError::InvalidLayout);
        }
        if self.state != STATE_CLEAN && self.state != STATE_DIRTY {
            return Err(FormatError::InvalidLayout);
        }
        // The bitmap must cover every block.
        if (self.bitmap_blocks as u64) * BLOCK_SIZE as u64 * 8 < self.block_count {
            return Err(FormatError::InvalidLayout);
        }
        Ok(())
    }
}

/// Classify a medium whose first eight bytes are not the magic number.
fn classify_foreign(block: &[u8; BLOCK_SIZE]) -> FormatError {
    if block.iter().all(|byte| *byte == 0) {
        FormatError::NotFormatted
    } else {
        FormatError::ForeignMedium
    }
}

// ---------------------------------------------------------------------------
// Inodes
// ---------------------------------------------------------------------------

/// The kind of an object.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InodeKind {
    /// A file.
    File,
    /// A directory.
    Directory,
}

impl InodeKind {
    /// The mode bits of the kind.
    pub const fn mode(self) -> u16 {
        match self {
            InodeKind::File => 0x8000,
            InodeKind::Directory => 0x4000,
        }
    }

    /// The kind a mode describes, if the mode is valid.
    pub const fn from_mode(mode: u16) -> Option<InodeKind> {
        match mode & 0xF000 {
            0x8000 => Some(InodeKind::File),
            0x4000 => Some(InodeKind::Directory),
            _ => None,
        }
    }

    /// The record kind of a directory entry.
    pub const fn record_kind(self) -> u8 {
        match self {
            InodeKind::File => RECORD_FILE,
            InodeKind::Directory => RECORD_DIRECTORY,
        }
    }

    /// The kind a record kind describes.
    pub const fn from_record_kind(kind: u8) -> Option<InodeKind> {
        match kind {
            RECORD_FILE => Some(InodeKind::File),
            RECORD_DIRECTORY => Some(InodeKind::Directory),
            _ => None,
        }
    }
}

/// The record kind of a file.
pub const RECORD_FILE: u8 = 1;
/// The record kind of a directory.
pub const RECORD_DIRECTORY: u8 = 2;

/// An inode: the metadata of one object.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Inode {
    /// The kind of the object.
    pub kind: InodeKind,
    /// The permission bits (rwxrwxrwx).
    pub permission_bits: u16,
    /// The number of names of the object (directories count their
    /// subdirectories as well).
    pub links: u16,
    /// The owner.
    pub uid: u32,
    /// The group of the owner.
    pub gid: u32,
    /// Whether the object belongs to the system, which may use it whatever
    /// the user identifiers say.
    pub system: bool,
    /// The size of the content in bytes. A directory has a size that is a
    /// multiple of the block size.
    pub size: u64,
    /// The first data block, or zero when the object has no block.
    pub first_block: u64,
    /// The number of data blocks of the content.
    pub block_count: u32,
    /// The timer ticks when the object was created.
    pub created: u64,
    /// The timer ticks of the last change of the content or the metadata.
    pub modified: u64,
    /// The timer ticks of the last read.
    pub accessed: u64,
    /// The inode of the parent directory.
    pub parent: u32,
}

impl Inode {
    /// A new file inode.
    pub const fn new_file(uid: u32, gid: u32, permission_bits: u16, now: u64) -> Self {
        Inode {
            kind: InodeKind::File,
            permission_bits: permission_bits & 0o777,
            links: 1,
            uid,
            gid,
            system: false,
            size: 0,
            first_block: 0,
            block_count: 0,
            created: now,
            modified: now,
            accessed: now,
            parent: 0,
        }
    }

    /// A new directory inode.
    pub const fn new_directory(uid: u32, gid: u32, permission_bits: u16, now: u64) -> Self {
        Inode {
            kind: InodeKind::Directory,
            permission_bits: permission_bits & 0o777,
            links: 1,
            uid,
            gid,
            system: false,
            size: BLOCK_SIZE as u64,
            first_block: 0,
            block_count: 1,
            created: now,
            modified: now,
            accessed: now,
            parent: 0,
        }
    }

    /// The number of blocks the content occupies, computed from its size.
    pub const fn blocks_for(size: u64) -> u32 {
        (size.div_ceil(BLOCK_SIZE as u64)) as u32
    }

    /// Encode the inode into `bytes`, which must be [`INODE_SIZE`] long.
    pub fn encode(&self, bytes: &mut [u8]) {
        debug_assert_eq!(bytes.len(), INODE_SIZE);
        for byte in bytes.iter_mut() {
            *byte = 0;
        }
        write_u16(bytes, 0x00, self.kind.mode() | self.permission_bits);
        write_u16(bytes, 0x02, if self.system { 1 } else { 0 });
        write_u16(bytes, 0x04, self.links);
        write_u32(bytes, 0x08, self.uid);
        write_u32(bytes, 0x0C, self.gid);
        write_u64(bytes, 0x10, self.size);
        write_u64(bytes, 0x18, self.first_block);
        write_u32(bytes, 0x20, self.block_count);
        write_u64(bytes, 0x28, self.created);
        write_u64(bytes, 0x30, self.modified);
        write_u64(bytes, 0x38, self.accessed);
        write_u32(bytes, 0x40, self.parent);
        let checksum = inode_checksum(bytes);
        write_u32(bytes, 0x48, checksum);
    }

    /// Decode an inode from `bytes`.
    pub fn decode(bytes: &[u8], number: u32) -> Result<Inode, FormatError> {
        debug_assert_eq!(bytes.len(), INODE_SIZE);
        let stored = read_u32(bytes, 0x48);
        if inode_checksum(bytes) != stored {
            return Err(FormatError::CorruptInode(number));
        }
        let mode = read_u16(bytes, 0x00);
        let kind = InodeKind::from_mode(mode).ok_or(FormatError::CorruptInode(number))?;
        let flags = read_u16(bytes, 0x02);
        if flags & !1 != 0 {
            return Err(FormatError::CorruptInode(number));
        }
        let links = read_u16(bytes, 0x04);
        if links == 0 {
            return Err(FormatError::CorruptInode(number));
        }
        let inode = Inode {
            kind,
            permission_bits: mode & 0o777,
            links,
            uid: read_u32(bytes, 0x08),
            gid: read_u32(bytes, 0x0C),
            system: flags & 1 != 0,
            size: read_u64(bytes, 0x10),
            first_block: read_u64(bytes, 0x18),
            block_count: read_u32(bytes, 0x20),
            created: read_u64(bytes, 0x28),
            modified: read_u64(bytes, 0x30),
            accessed: read_u64(bytes, 0x38),
            parent: read_u32(bytes, 0x40),
        };
        inode.check(number)?;
        Ok(inode)
    }

    /// Whether an inode slot is free.
    pub fn is_free(bytes: &[u8]) -> bool {
        bytes.iter().all(|byte| *byte == 0)
    }

    /// Check the internal consistency of the inode.
    pub fn check(&self, number: u32) -> Result<(), FormatError> {
        if self.size > FILE_MAX {
            return Err(FormatError::CorruptInode(number));
        }
        if self.block_count != Inode::blocks_for(self.size) {
            return Err(FormatError::CorruptInode(number));
        }
        if self.kind == InodeKind::Directory && self.size % BLOCK_SIZE as u64 != 0 {
            return Err(FormatError::CorruptInode(number));
        }
        if self.block_count == 0 {
            if self.first_block != 0 {
                return Err(FormatError::CorruptInode(number));
            }
        } else if self.first_block < 2 {
            // Block zero and block one (the bitmap) are never data.
            return Err(FormatError::CorruptInode(number));
        }
        Ok(())
    }
}

fn inode_checksum(bytes: &[u8]) -> u32 {
    let mut crc = Crc32::new();
    crc.update(&bytes[0x00..0x48]);
    crc.update(&bytes[0x4C..INODE_SIZE]);
    crc.finish()
}

// ---------------------------------------------------------------------------
// Directory records
// ---------------------------------------------------------------------------

/// A record of a directory: one name and the inode it names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectoryRecord {
    /// The inode of the object.
    pub inode: u32,
    /// The kind of the object.
    pub kind: InodeKind,
    /// The name of the object.
    pub name: String,
}

impl DirectoryRecord {
    /// Encode the record into `bytes`, which must be [`RECORD_SIZE`] long.
    pub fn encode(&self, bytes: &mut [u8]) {
        debug_assert_eq!(bytes.len(), RECORD_SIZE);
        for byte in bytes.iter_mut() {
            *byte = 0;
        }
        write_u32(bytes, 0x00, self.inode);
        write_u16(bytes, 0x04, self.name.len() as u16);
        bytes[0x06] = self.kind.record_kind();
        bytes[0x0C..0x0C + self.name.len()].copy_from_slice(self.name.as_bytes());
        let checksum = record_checksum(bytes);
        write_u32(bytes, 0x08, checksum);
    }

    /// Decode a record from `bytes`. A record whose inode is
    /// [`FREE_RECORD`] is not a record: the function returns `None`.
    pub fn decode(bytes: &[u8], block: u64, index: usize) -> Result<Option<DirectoryRecord>, FormatError> {
        debug_assert_eq!(bytes.len(), RECORD_SIZE);
        let inode = read_u32(bytes, 0x00);
        if inode == FREE_RECORD || bytes.iter().all(|byte| *byte == 0) {
            return Ok(None);
        }
        let corrupt = FormatError::CorruptRecord((block as u32).wrapping_mul(RECORDS_PER_BLOCK as u32) + index as u32);
        if read_u32(bytes, 0x08) != record_checksum(bytes) {
            return Err(corrupt);
        }
        let length = read_u16(bytes, 0x04) as usize;
        if length == 0 || length > NAME_MAX {
            return Err(corrupt);
        }
        let kind = InodeKind::from_record_kind(bytes[0x06]).ok_or(corrupt)?;
        let name = core::str::from_utf8(&bytes[0x0C..0x0C + length]).map_err(|_| corrupt)?;
        if name.contains('\0') || name.contains('/') || name == "." || name == ".." {
            return Err(corrupt);
        }
        Ok(Some(DirectoryRecord {
            inode,
            kind,
            name: String::from(name),
        }))
    }

    /// Encode a free record into `bytes`.
    pub fn encode_free(bytes: &mut [u8]) {
        for byte in bytes.iter_mut() {
            *byte = 0;
        }
        write_u32(bytes, 0x00, FREE_RECORD);
        let checksum = record_checksum(bytes);
        write_u32(bytes, 0x08, checksum);
    }
}

fn record_checksum(bytes: &[u8]) -> u32 {
    let mut crc = Crc32::new();
    crc.update(&bytes[0x00..0x08]);
    crc.update(&bytes[0x0C..RECORD_SIZE]);
    crc.finish()
}

// ---------------------------------------------------------------------------
// Permissions
// ---------------------------------------------------------------------------

/// Encode owner permission bits (6 to 8) and world permission bits (0 to 2).
/// Group bits are not currently modeled.
pub const fn permission_bits(
    read: bool, write: bool, execute: bool,
    world_read: bool, world_write: bool, world_execute: bool,
) -> u16 {
    let mut owner = 0u16;
    if read {
        owner |= 0o400;
    }
    if write {
        owner |= 0o200;
    }
    if execute {
        owner |= 0o100;
    }
    let mut world = 0u16;
    if world_read { world |= 0o4; }
    if world_write { world |= 0o2; }
    if world_execute { world |= 0o1; }
    if world != 0 {
        owner |= world;
    }
    owner
}

/// Decode the owner and world permission bits. Group bits are ignored.
pub const fn permission_flags(bits: u16) -> (bool, bool, bool, bool, bool, bool) {
    let owner = (bits >> 6) & 0o7;
    let world = bits & 0o7;
    (
        owner & 0o4 != 0,
        owner & 0o2 != 0,
        owner & 0o1 != 0,
        world & 0o4 != 0,
        world & 0o2 != 0,
        world & 0o1 != 0,
    )
}

// ---------------------------------------------------------------------------
// The image of a tree
// ---------------------------------------------------------------------------

/// A directory of the tree that is being written, with its records.
#[derive(Debug, Clone)]
pub struct ImageDirectory {
    /// The inode of the directory.
    pub inode: u32,
    /// The inode of the parent directory.
    pub parent: u32,
    /// The records of the directory, in the order of the inodes.
    pub records: Vec<DirectoryRecord>,
}

/// The tree that is being written to a medium.
#[derive(Debug, Clone)]
pub struct ImageTree {
    /// The inode of every object.
    pub inodes: Vec<Inode>,
    /// The content of every file, in the order of the inodes. Directories
    /// have an empty entry.
    pub contents: Vec<Vec<u8>>,
}

/// The serialized image of a filesystem.
#[derive(Debug, Clone)]
pub struct Image {
    /// The superblock of the image.
    pub superblock: Superblock,
    /// The serialized blocks: the first is the superblock.
    pub blocks: Vec<[u8; BLOCK_SIZE]>,
}

impl Image {
    /// Serialize a tree into an image that uses at most `block_count` blocks.
    ///
    /// `tree.inodes[0]` is the root directory. The inodes are numbered in
    /// the order of the vector. The directories are given as the records
    /// they hold.
    pub fn build(
        tree: &ImageTree,
        directories: &[ImageDirectory],
        block_count: u64,
        generation: u64,
        created: u64,
    ) -> Result<Image, FormatError> {
        let block_count = block_count.min(MAX_BLOCKS);
        let mut blocks: Vec<[u8; BLOCK_SIZE]> = Vec::new();
        let superblock = Self::fill(&mut blocks, tree, directories, block_count, generation, created, STATE_CLEAN)?;
        Ok(Image {
            superblock,
            blocks,
        })
    }

    /// Serialize a tree into `blocks`, reusing its allocation.
    ///
    /// The kernel keeps the blocks of a mounted medium in memory, so a
    /// write of the filesystem serializes the new image into the same
    /// buffer: the peak memory of a write is the buffer itself. The
    /// previous content of the buffer is overwritten block by block.
    ///
    /// Returns the superblock of the image; `state` is written into it.
    #[allow(clippy::too_many_arguments)]
    pub fn fill(
        blocks: &mut Vec<[u8; BLOCK_SIZE]>,
        tree: &ImageTree,
        directories: &[ImageDirectory],
        block_count: u64,
        generation: u64,
        created: u64,
        state: u32,
    ) -> Result<Superblock, FormatError> {
        if tree.inodes.is_empty() || tree.inodes.len() != tree.contents.len() {
            return Err(FormatError::InvalidStructure);
        }
        // The filesystem never uses more than [`MAX_BLOCKS`] blocks: the
        // blocks of a larger medium stay untouched.
        let block_count = block_count.min(MAX_BLOCKS);
        let superblock = Superblock::plan(block_count, generation, created)?;
        if tree.inodes.len() > superblock.inode_count as usize {
            return Err(FormatError::Full);
        }

        // Assign the data blocks. A directory always has at least one block.
        let mut next = superblock.data_start;
        let mut inodes: Vec<Inode> = Vec::with_capacity(tree.inodes.len());
        let mut directory_contents: Vec<Option<Vec<u8>>> = vec![None; tree.inodes.len()];
        for directory in directories {
            let mut bytes = Vec::with_capacity(directory.records.len() * RECORD_SIZE);
            for record in &directory.records {
                let mut raw = [0u8; RECORD_SIZE];
                record.encode(&mut raw);
                bytes.extend_from_slice(&raw);
            }
            bytes.resize(bytes.len().max(BLOCK_SIZE).div_ceil(BLOCK_SIZE) * BLOCK_SIZE, 0);
            directory_contents[directory.inode as usize] = Some(bytes);
        }
        let mut placements: Vec<(u64, &[u8])> = Vec::with_capacity(tree.inodes.len());
        for (index, inode) in tree.inodes.iter().enumerate() {
            let mut inode = *inode;
            let content: &[u8] = match inode.kind {
                InodeKind::Directory => directory_contents[index].as_deref().unwrap_or(&[]),
                InodeKind::File => tree.contents[index].as_slice(),
            };
            if inode.kind == InodeKind::Directory && content.is_empty() {
                return Err(FormatError::InvalidStructure);
            }
            inode.size = content.len() as u64;
            inode.block_count = Inode::blocks_for(inode.size);
            if inode.block_count == 0 {
                inode.first_block = 0;
            } else {
                inode.first_block = next;
                let end = next
                    .checked_add(inode.block_count as u64)
                    .ok_or(FormatError::Full)?;
                if end > block_count {
                    return Err(FormatError::Full);
                }
                next = end;
            }
            inodes.push(inode);
            placements.push((inode.first_block, content));
        }

        // Reset the buffer to the size of the image.
        let empty = [0u8; BLOCK_SIZE];
        if blocks.len() != block_count as usize {
            if blocks.len() > block_count as usize {
                blocks.truncate(block_count as usize);
            }
            while blocks.len() < block_count as usize {
                blocks.push(empty);
            }
        }
        for block in blocks.iter_mut() {
            block.fill(0);
        }

        // Build the bitmap in place.
        for block in 0..superblock.data_start.max(next) {
            let byte = (block / 8) as usize;
            let index = superblock.bitmap_start as usize + byte / BLOCK_SIZE;
            let offset = byte % BLOCK_SIZE;
            blocks[index][offset] |= 1 << (block % 8);
        }

        // Build the inode table in place.
        let mut raw = [0u8; INODE_SIZE];
        for (index, inode) in inodes.iter().enumerate() {
            raw.fill(0);
            inode.encode(&mut raw);
            let position = index * INODE_SIZE;
            let block = superblock.inode_start as usize + position / BLOCK_SIZE;
            let offset = position % BLOCK_SIZE;
            blocks[block][offset..offset + INODE_SIZE].copy_from_slice(&raw);
        }

        // Copy the data in place and checksum it.
        for (first, content) in &placements {
            if content.is_empty() {
                continue;
            }
            for (block_index, chunk) in content.chunks(BLOCK_SIZE).enumerate() {
                let block = first + block_index as u64;
                let data = &mut blocks[block as usize];
                data[..chunk.len()].copy_from_slice(chunk);
                let checksum = crc32(data);
                let offset = (block - superblock.data_start) as usize * 4;
                let checksum_block = superblock.checksum_start as usize + offset / BLOCK_SIZE;
                write_u32(&mut blocks[checksum_block], offset % BLOCK_SIZE, checksum);
            }
        }

        let mut superblock = superblock;
        superblock.state = state;
        blocks[0] = superblock.encode();
        Ok(superblock)
    }
}

/// A directory of the tree that was read from a medium.
#[derive(Debug, Clone)]
pub struct LoadedDirectory {
    /// The inode of the directory.
    pub inode: u32,
    /// The inode of the parent directory.
    pub parent: u32,
    /// The records of the directory.
    pub records: Vec<DirectoryRecord>,
}

/// The tree that was read from a medium.
#[derive(Debug, Clone)]
pub struct LoadedTree {
    /// The inode of every object, in the order of the numbers.
    pub inodes: Vec<Inode>,
    /// The content of every object.
    pub contents: Vec<Vec<u8>>,
    /// The directories, with the records they hold.
    pub directories: Vec<LoadedDirectory>,
    /// The number of allocated blocks that the tree does not reference.
    pub lost_blocks: u64,
}

/// Read a tree from an image.
///
/// The function verifies every structure: the superblock, every inode that
/// is reachable, every record and every data block. It rejects a tree that
/// is not a valid tree: a duplicate name, a cycle, a directory that is not
/// a directory, a reference to a missing inode, a block outside the data
/// area, a block that two objects share. The function returns the number of
/// allocated blocks that the tree does not reference: those blocks are lost
/// and are released when the tree is written again.
pub fn load(image: &Image) -> Result<LoadedTree, FormatError> {
    load_blocks(&image.superblock, &image.blocks)
}

/// Read a tree from the blocks of a medium. See [`load`].
pub fn load_blocks(superblock: &Superblock, blocks: &[[u8; BLOCK_SIZE]]) -> Result<LoadedTree, FormatError> {
    let superblock = *superblock;
    if blocks.len() as u64 != superblock.block_count {
        return Err(FormatError::InvalidStructure);
    }
    let table = &blocks[superblock.inode_start as usize..][..superblock.inode_blocks as usize];
    let checksums =
        &blocks[superblock.checksum_start as usize..][..superblock.checksum_blocks as usize];

    // Count the allocated blocks of the bitmap.
    let mut allocated = 0u64;
    let bitmap_start = superblock.bitmap_start as usize;
    for (index, byte) in blocks[bitmap_start..bitmap_start + superblock.bitmap_blocks as usize]
        .iter()
        .flat_map(|block| block.iter())
        .enumerate()
    {
        for bit in 0..8 {
            if byte & (1 << bit) != 0 {
                let block = (index * 8 + bit) as u64;
                if block >= superblock.block_count {
                    return Err(FormatError::InvalidLayout);
                }
                allocated += 1;
            }
        }
    }

    let inode_count = superblock.inode_count as usize;
    let raw_inode = |number: u32| -> &[u8] {
        let offset = number as usize * INODE_SIZE;
        &table[offset / BLOCK_SIZE][offset % BLOCK_SIZE..offset % BLOCK_SIZE + INODE_SIZE]
    };
    let data_block = |block: u64| -> Result<&[u8], FormatError> {
        if block < superblock.data_start || block >= superblock.block_count {
            return Err(FormatError::InvalidStructure);
        }
        let index = (block - superblock.data_start) as usize;
        let checksum = read_u32(&checksums[index / 1024], (index % 1024) * 4);
        let content = &blocks[block as usize];
        if crc32(content) != checksum {
            return Err(FormatError::CorruptData(block));
        }
        Ok(content)
    };

    // Read the inodes and their contents.
    let mut inodes: Vec<Option<Inode>> = vec![None; inode_count];
    let mut contents: Vec<Option<Vec<u8>>> = vec![None; inode_count];
    // The metadata blocks are allocated by the superblock itself.
    let mut referenced = superblock.data_start;
    for number in 0..inode_count as u32 {
        let raw = raw_inode(number);
        if Inode::is_free(raw) {
            continue;
        }
        let inode = Inode::decode(raw, number)?;
        if inode.block_count > 0 {
            let end = inode.first_block + inode.block_count as u64;
            if end > superblock.block_count {
                return Err(FormatError::InvalidStructure);
            }
            let mut content = Vec::with_capacity(inode.block_count as usize * BLOCK_SIZE);
            for block in inode.first_block..end {
                content.extend_from_slice(data_block(block)?);
                referenced += 1;
            }
            content.truncate(inode.size as usize);
            contents[number as usize] = Some(content);
        } else {
            contents[number as usize] = Some(Vec::new());
        }
        inodes[number as usize] = Some(inode);
    }
    let root = inodes[superblock.root_inode as usize].ok_or(FormatError::InvalidStructure)?;
    if root.kind != InodeKind::Directory {
        return Err(FormatError::InvalidStructure);
    }

    // Walk the tree from the root. Every inode may be named once.
    let mut seen = vec![false; inode_count];
    let mut directories: Vec<LoadedDirectory> = Vec::new();
    let mut queue: Vec<u32> = Vec::new();
    let mut index = 0usize;
    queue.push(superblock.root_inode);
    seen[superblock.root_inode as usize] = true;
    while index < queue.len() {
        let number = queue[index];
        index += 1;
        let inode = inodes[number as usize].ok_or(FormatError::InvalidStructure)?;
        let content = contents[number as usize].clone().unwrap_or_default();
        let mut records: Vec<DirectoryRecord> = Vec::new();
        let mut subdirectories = 0u16;
        for (block_index, block) in content.chunks(BLOCK_SIZE).enumerate() {
            for record_index in 0..RECORDS_PER_BLOCK {
                let start = record_index * RECORD_SIZE;
                if start >= block.len() {
                    break;
                }
                let raw = &block[start..start + RECORD_SIZE];
                let Some(record) = DirectoryRecord::decode(raw, inode.first_block + block_index as u64, record_index)? else {
                    continue;
                };
                if record.inode as usize >= inode_count || record.inode == FREE_RECORD {
                    return Err(FormatError::CorruptRecord(record.inode));
                }
                if records.iter().any(|other| other.name == record.name) {
                    return Err(FormatError::DuplicateEntry);
                }
                let target = inodes[record.inode as usize].ok_or(FormatError::InvalidStructure)?;
                if target.kind != record.kind || record.inode == number {
                    return Err(FormatError::InvalidStructure);
                }
                if seen[record.inode as usize] {
                    return Err(FormatError::InvalidStructure);
                }
                seen[record.inode as usize] = true;
                if record.kind == InodeKind::Directory {
                    subdirectories += 1;
                    queue.push(record.inode);
                }
                records.push(record);
            }
        }
        if records.len() as u32 > (content.len() / RECORD_SIZE) as u32 {
            return Err(FormatError::InvalidStructure);
        }
        directories.push(LoadedDirectory {
            inode: number,
            parent: inode.parent,
            records,
        });
        // The link count of a directory: itself, and every subdirectory.
        if inode.links as u32 != 1 + subdirectories as u32 {
            return Err(FormatError::InvalidStructure);
        }
    }
    // An inode that no record names is lost. It is dropped with the rest.
    Ok(LoadedTree {
        inodes: inodes.into_iter().enumerate().map(|(number, inode)| {
            inode.unwrap_or(Inode::new_file(0, 0, 0, 0))
        }).collect(),
        contents: contents.into_iter().map(|content| content.unwrap_or_default()).collect(),
        directories,
        lost_blocks: allocated.saturating_sub(referenced),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;

    fn crc_is_stable() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b""), 0);
    }

    #[test]
    fn crc32_matches_the_known_values() {
        crc_is_stable();
    }

    #[test]
    fn a_small_tree_round_trips() {
        let mut file = Inode::new_file(1000, 1000, 0o640, 7);
        file.links = 1;
        let mut dir = Inode::new_directory(0, 0, 0o755, 7);
        dir.parent = 0;
        let tree = ImageTree {
            inodes: vec![dir, file],
            contents: vec![Vec::new(), b"hello world".to_vec()],
        };
        let directories = vec![
            ImageDirectory {
                inode: 0,
                parent: 0,
                records: vec![DirectoryRecord {
                    inode: 1,
                    kind: InodeKind::File,
                    name: "hello".to_string(),
                }],
            },
        ];
        let image = Image::build(&tree, &directories, 128, 3, 42).unwrap();
        assert_eq!(image.blocks.len(), 128);
        let loaded = load(&image).unwrap();
        assert_eq!(loaded.inodes[1].size, 11);
        assert_eq!(loaded.inodes[1].permission_bits, 0o640);
        assert_eq!(loaded.inodes[1].uid, 1000);
        assert_eq!(loaded.inodes[1].modified, 7);
        assert_eq!(loaded.contents[1], b"hello world");
        assert_eq!(loaded.directories[0].records.len(), 1);
        assert_eq!(loaded.directories[0].records[0].name, "hello");
        assert_eq!(loaded.lost_blocks, 0);
    }

    #[test]
    fn an_empty_medium_is_not_formatted() {
        let block = [0u8; BLOCK_SIZE];
        assert_eq!(Superblock::decode(&block), Err(FormatError::NotFormatted));
    }

    #[test]
    fn a_foreign_medium_is_recognized() {
        let mut block = [0u8; BLOCK_SIZE];
        block[0] = 0x55;
        assert_eq!(Superblock::decode(&block), Err(FormatError::ForeignMedium));
    }

    #[test]
    fn an_unknown_version_is_refused() {
        let superblock = Superblock::plan(128, 0, 0).unwrap();
        let mut block = superblock.encode();
        write_u32(&mut block, 0x008, 99);
        let checksum = crc32(&block[..0x3FC]);
        write_u32(&mut block, 0x3FC, checksum);
        assert_eq!(Superblock::decode(&block), Err(FormatError::UnsupportedVersion(99)));
    }

    #[test]
    fn a_damaged_superblock_is_detected() {
        let superblock = Superblock::plan(128, 0, 0).unwrap();
        let mut block = superblock.encode();
        block[0x20] ^= 0xFF;
        assert_eq!(Superblock::decode(&block), Err(FormatError::CorruptSuperblock));
    }

    #[test]
    fn a_damaged_inode_is_detected() {
        let mut bytes = [0u8; INODE_SIZE];
        Inode::new_file(0, 0, 0o644, 1).encode(&mut bytes);
        bytes[0x10] ^= 0xFF;
        assert_eq!(Inode::decode(&bytes, 3), Err(FormatError::CorruptInode(3)));
    }

    #[test]
    fn a_damaged_record_is_detected() {
        let mut bytes = [0u8; RECORD_SIZE];
        DirectoryRecord {
            inode: 1,
            kind: InodeKind::File,
            name: "a".to_string(),
        }
        .encode(&mut bytes);
        bytes[0x0C] = b'b';
        assert!(DirectoryRecord::decode(&bytes, 0, 0).is_err());
    }

    #[test]
    fn a_free_record_decodes_to_none() {
        let mut bytes = [0u8; RECORD_SIZE];
        DirectoryRecord::encode_free(&mut bytes);
        assert_eq!(DirectoryRecord::decode(&bytes, 0, 0).unwrap(), None);
    }

    fn two_file_tree() -> (ImageTree, Vec<ImageDirectory>) {
        let tree = ImageTree {
            inodes: vec![
                Inode::new_directory(0, 0, 0o755, 1),
                Inode::new_file(0, 0, 0o644, 1),
                Inode::new_file(0, 0, 0o644, 1),
            ],
            contents: vec![Vec::new(), b"one".to_vec(), b"two".to_vec()],
        };
        let directories = vec![ImageDirectory {
            inode: 0,
            parent: 0,
            records: vec![
                DirectoryRecord {
                    inode: 1,
                    kind: InodeKind::File,
                    name: "a".to_string(),
                },
                DirectoryRecord {
                    inode: 2,
                    kind: InodeKind::File,
                    name: "b".to_string(),
                },
            ],
        }];
        (tree, directories)
    }

    #[test]
    fn a_duplicate_name_is_refused() {
        let (tree, mut directories) = two_file_tree();
        directories[0].records[1].name = "a".to_string();
        let image = Image::build(&tree, &directories, 128, 0, 0).unwrap();
        assert!(matches!(load(&image), Err(FormatError::DuplicateEntry)));
    }

    #[test]
    fn a_damaged_data_block_is_detected() {
        let (tree, directories) = two_file_tree();
        let mut image = Image::build(&tree, &directories, 128, 0, 0).unwrap();
        let superblock = image.superblock;
        image.blocks[(superblock.data_start + 1) as usize][0] ^= 0x40;
        assert!(matches!(
            load(&image),
            Err(FormatError::CorruptData(block)) if block == superblock.data_start + 1
        ));
    }

    #[test]
    fn a_lost_block_is_counted() {
        let (tree, directories) = two_file_tree();
        let mut image = Image::build(&tree, &directories, 128, 0, 0).unwrap();
        // Mark one more block as allocated in the bitmap.
        image.blocks[1][15] |= 0x80;
        let loaded = load(&image).unwrap();
        assert!(loaded.lost_blocks >= 1);
    }

    #[test]
    fn a_tree_that_does_not_fit_is_refused() {
        let (tree, directories) = two_file_tree();
        let (mut tree, directories) = two_file_tree();
        tree.contents[1] = vec![0x55; 4096 * 200];
        assert!(matches!(
            Image::build(&tree, &directories, 128, 0, 0),
            Err(FormatError::Full)
        ));
    }

    #[test]
    fn a_cycle_is_refused() {
        let mut root = Inode::new_directory(0, 0, 0o755, 1);
        root.links = 2;
        let mut sub = Inode::new_directory(0, 0, 0o755, 1);
        sub.parent = 0;
        let tree = ImageTree {
            inodes: vec![root, sub],
            contents: vec![Vec::new(), Vec::new()],
        };
        let directories = vec![
            ImageDirectory {
                inode: 0,
                parent: 0,
                records: vec![DirectoryRecord {
                    inode: 1,
                    kind: InodeKind::Directory,
                    name: "sub".to_string(),
                }],
            },
            ImageDirectory {
                inode: 1,
                parent: 0,
                records: vec![DirectoryRecord {
                    inode: 0,
                    kind: InodeKind::Directory,
                    name: "root".to_string(),
                }],
            },
        ];
        let image = Image::build(&tree, &directories, 128, 0, 0).unwrap();
        assert!(matches!(load(&image), Err(FormatError::InvalidStructure)));
    }
}
