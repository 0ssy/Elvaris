//! The filesystem of the kernel.
//!
//! The filesystem keeps the directory tree in the kernel heap while it is
//! mounted, and it reads and writes the medium through the on-disk format
//! of [`crate::fs::format`]. A filesystem whose device is a disk survives a
//! restart: the kernel writes the changed blocks into the device on every
//! [`MemFs::sync`], and it reads them back when it mounts the device.
//!
//! # Medium states
//!
//! | State | Meaning | What the kernel does |
//! |-------|---------|----------------------|
//! | formatted | the superblock is valid and its checksum matches | mount it |
//! | empty | every byte of the superblock is zero | never format it silently |
//! | foreign | the medium holds another magic number | leave it untouched |
//! | corrupt | the magic matches but a checksum or a layout rule fails | leave it untouched |
//! | unsupported | the magic matches and the version is unknown | leave it untouched |
//!
//! # Consistency
//!
//! There is no journal. A mounted filesystem is marked dirty in its
//! superblock. On [`MemFs::sync`] the data blocks are written first, then
//! the metadata, and the superblock last. A crash during a write therefore
//! leaves the medium in the old state, in the new state, or in a state the
//! next mount rejects: the full consistency check of [`format::load`] runs
//! on every mount, and a tree that does not pass it is not mounted. A dirty
//! medium that passes the check is mounted and its unreferenced blocks are
//! released on the next write.
//!
//! # Limits
//!
//! - The number of open handles is [`MAX_OPEN_HANDLES`].
//! - A name is at most [`format::NAME_MAX`] bytes.
//! - A file is at most [`format::FILE_MAX`] bytes.
//! - A handle names a path, so a handle to a renamed or deleted object
//!   reports [`FsError::NotFound`] when it is used.
//! - There are no symbolic links, hard links, device files and pipes.

use alloc::boxed::Box;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::block::{BlockDevice, BlockError, MemoryBlockDevice};
use crate::fs::format::{
    self, DirectoryRecord, FormatError, Image, ImageDirectory, ImageTree, Inode, InodeKind,
    LoadedTree,
};
use crate::fs::path::Path;
use crate::fs::{
    Access, DirEntry, FileHandle, FileMetadata, FileSystem, FileType, FsError, Identity, OpenFlags,
    Owner, Permissions,
};

/// The number of sectors the memory device of a new in-memory filesystem has.
pub const DEFAULT_SECTORS: usize = 2048;

/// The maximum number of handles that are open at the same time.
pub const MAX_OPEN_HANDLES: usize = 32;

/// The clock the filesystem uses for the timestamps.
///
/// The kernel has no real-time clock. The timestamps are the number of timer
/// interrupts since the machine started, with the resolution of the timer
/// interrupt (about ten milliseconds in QEMU).
pub fn default_clock() -> u64 {
    crate::cpu::timer::timer_ticks()
}

/// The timestamps of an object, in timer ticks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Timestamps {
    /// When the object was created.
    pub created: u64,
    /// When the content or the metadata was last changed.
    pub modified: u64,
    /// When the content was last read.
    pub accessed: u64,
}

impl Timestamps {
    /// The timestamps of an object that was just created.
    pub const fn at(now: u64) -> Self {
        Timestamps {
            created: now,
            modified: now,
            accessed: now,
        }
    }
}

/// A node of the directory tree.
#[derive(Debug, Clone)]
enum Node {
    /// A directory: named entries.
    Directory {
        entries: Vec<(String, Node)>,
        permissions: Permissions,
        timestamps: Timestamps,
    },
    /// A file: a sequence of bytes.
    File {
        data: Vec<u8>,
        permissions: Permissions,
        timestamps: Timestamps,
    },
}

impl Node {
    fn new_directory(permissions: Permissions, now: u64) -> Self {
        Node::Directory {
            entries: Vec::new(),
            permissions,
            timestamps: Timestamps::at(now),
        }
    }

    fn new_file(permissions: Permissions, now: u64) -> Self {
        Node::File {
            data: Vec::new(),
            permissions,
            timestamps: Timestamps::at(now),
        }
    }

    fn file_type(&self) -> FileType {
        match self {
            Node::Directory { .. } => FileType::Directory,
            Node::File { .. } => FileType::File,
        }
    }

    fn permissions(&self) -> Permissions {
        match self {
            Node::Directory { permissions, .. } => *permissions,
            Node::File { permissions, .. } => *permissions,
        }
    }

    fn permissions_mut(&mut self) -> &mut Permissions {
        match self {
            Node::Directory { permissions, .. } => permissions,
            Node::File { permissions, .. } => permissions,
        }
    }

    fn timestamps(&self) -> Timestamps {
        match self {
            Node::Directory { timestamps, .. } => *timestamps,
            Node::File { timestamps, .. } => *timestamps,
        }
    }

    fn timestamps_mut(&mut self) -> &mut Timestamps {
        match self {
            Node::Directory { timestamps, .. } => timestamps,
            Node::File { timestamps, .. } => timestamps,
        }
    }

    /// The size of the node in bytes.
    fn size(&self) -> u64 {
        match self {
            Node::Directory { .. } => 0,
            Node::File { data, .. } => data.len() as u64,
        }
    }

    fn entry(&self, name: &str) -> Option<&Node> {
        match self {
            Node::Directory { entries, .. } => entries
                .iter()
                .find(|(entry_name, _)| entry_name == name)
                .map(|(_, node)| node),
            Node::File { .. } => None,
        }
    }

    fn entry_mut(&mut self, name: &str) -> Option<&mut Node> {
        match self {
            Node::Directory { entries, .. } => entries
                .iter_mut()
                .find(|(entry_name, _)| entry_name == name)
                .map(|(_, node)| node),
            Node::File { .. } => None,
        }
    }

    fn insert(&mut self, name: &str, node: Node) -> Result<(), FsError> {
        match self {
            Node::Directory { entries, .. } => {
                if entries.iter().any(|(entry_name, _)| entry_name == name) {
                    return Err(FsError::AlreadyExists);
                }
                entries.push((name.to_string(), node));
                Ok(())
            }
            Node::File { .. } => Err(FsError::NotADirectory),
        }
    }

    fn remove(&mut self, name: &str) -> Option<Node> {
        match self {
            Node::Directory { entries, .. } => {
                let index = entries
                    .iter()
                    .position(|(entry_name, _)| entry_name == name)?;
                Some(entries.remove(index).1)
            }
            Node::File { .. } => None,
        }
    }

    /// The number of data blocks the node occupies on a medium.
    fn data_blocks(&self) -> u64 {
        match self {
            Node::Directory { entries, .. } => {
                let records = entries.len() as u64 * format::RECORD_SIZE as u64;
                records.max(format::BLOCK_SIZE as u64).div_ceil(format::BLOCK_SIZE as u64)
            }
            Node::File { data, .. } => (data.len() as u64).div_ceil(format::BLOCK_SIZE as u64),
        }
    }
}

/// The medium of the filesystem.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Medium {
    /// The blocks live in the kernel heap and are lost when the machine stops.
    Memory,
    /// The blocks live on a disk.
    Disk,
}

/// The limits of the medium a filesystem was mounted from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Capacity {
    block_count: u64,
    inode_count: u32,
    data_start: u64,
    data_blocks: u64,
}

/// What a mount found out about the medium.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MountInfo {
    /// The kind of the medium.
    pub medium: Medium,
    /// The number of times the filesystem was mounted, this one included.
    pub generation: u64,
    /// Whether the medium was marked dirty when it was mounted.
    pub recovered_from_dirty: bool,
    /// The number of allocated blocks that the tree did not reference.
    pub lost_blocks: u64,
    /// The number of data blocks of the medium.
    pub data_blocks: u64,
    /// The number of inodes of the medium.
    pub inode_count: u32,
}

/// An open file description: the state that a file descriptor stands for.
///
/// Two descriptors that `dup` created share one description, and so share
/// the position in the file.
#[derive(Debug, Clone)]
struct Description {
    path: Path,
    position: u64,
    refs: u32,
}

/// A file descriptor: a description and the flags the descriptor was opened with.
#[derive(Debug, Clone, Copy)]
struct Handle {
    description: u32,
    flags: OpenFlags,
}

/// The filesystem of the kernel.
pub struct MemFs {
    device: Box<dyn BlockDevice>,
    root: Node,
    handles: Vec<Option<Handle>>,
    descriptions: Vec<Option<Description>>,
    mounted: bool,
    identity: Identity,
    medium: Medium,
    capacity: Option<Capacity>,
    /// The image that the medium holds, block by block.
    disk: Vec<[u8; format::BLOCK_SIZE]>,
    read_only: bool,
    generation: u64,
    created: u64,
    clock: fn() -> u64,
    mount_info: Option<MountInfo>,
}

impl MemFs {
    /// Create an empty filesystem that lives in the kernel heap only.
    pub fn new() -> Self {
        Self::in_memory()
    }

    /// Create an empty filesystem on an in-memory device of `blocks` sectors.
    ///
    /// The device is a stand-in for a real medium: the filesystem must be
    /// formatted before it can be mounted.
    pub fn with_blocks(blocks: usize) -> Self {
        Self::with_device(Box::new(MemoryBlockDevice::new(blocks)))
    }

    /// Create an empty filesystem on a device.
    ///
    /// The filesystem does not read the device until it is mounted.
    pub fn with_device(device: Box<dyn BlockDevice>) -> Self {
        MemFs {
            device,
            root: Node::new_directory(Permissions::system_directory(), 0),
            handles: vec![None; MAX_OPEN_HANDLES],
            descriptions: vec![None; MAX_OPEN_HANDLES],
            mounted: false,
            identity: Identity::system(),
            medium: Medium::Disk,
            capacity: None,
            disk: Vec::new(),
            read_only: false,
            generation: 0,
            created: 0,
            clock: default_clock,
            mount_info: None,
        }
    }

    /// Create a filesystem that is not backed by a device.
    ///
    /// The tree lives in the kernel heap only. The image of the tree can be
    /// taken with [`MemFs::image`], and it can be installed again with
    /// [`MemFs::install_image`].
    pub fn in_memory() -> Self {
        let mut fs = Self::with_device(Box::new(MemoryBlockDevice::new(0)));
        fs.medium = Medium::Memory;
        fs
    }

    /// Format a device with an empty filesystem and return it.
    ///
    /// The old content of the device is discarded. The function is the only
    /// place where the kernel creates a filesystem: it never runs without
    /// an explicit request.
    pub fn format(mut device: Box<dyn BlockDevice>, now: u64) -> Result<MemFs, FsError> {
        let block_count = (device.block_count() / format::SECTORS_PER_BLOCK) as u64;
        let superblock = format::Superblock::plan(block_count, 0, now).map_err(format_error_to_fs)?;
        let tree = ImageTree {
            inodes: vec![Inode::new_directory(0, 0, 0o777, now)],
            contents: vec![Vec::new()],
        };
        let directories = vec![ImageDirectory {
            inode: 0,
            parent: 0,
            records: Vec::new(),
        }];
        let image =
            Image::build(&tree, &directories, block_count, 0, now).map_err(format_error_to_fs)?;
        debug_assert_eq!(image.superblock, superblock);
        write_blocks(&mut device, &image.blocks)?;
        let mut fs = Self::with_device(device);
        fs.capacity = Some(Capacity {
            block_count: superblock.block_count,
            inode_count: superblock.inode_count,
            data_start: superblock.data_start,
            data_blocks: superblock.data_blocks as u64,
        });
        fs.disk = image.blocks;
        fs.clock = default_clock;
        Ok(fs)
    }

    /// The identity the filesystem acts with.
    pub fn identity(&self) -> Identity {
        self.identity
    }

    /// Change the identity the filesystem acts with.
    pub fn set_identity(&mut self, identity: Identity) {
        self.identity = identity;
    }

    /// Change the clock the timestamps are taken from.
    pub fn set_clock(&mut self, clock: fn() -> u64) {
        self.clock = clock;
    }

    /// The medium of the filesystem.
    pub fn medium(&self) -> Medium {
        self.medium
    }

    /// Mount the filesystem read-only: every change is refused.
    pub fn set_read_only(&mut self, read_only: bool) {
        self.read_only = read_only;
    }

    /// Whether the filesystem is mounted read-only.
    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    /// The device the filesystem keeps its content in.
    pub fn device(&self) -> &dyn BlockDevice {
        self.device.as_ref()
    }

    /// The device the filesystem keeps its content in, for writing.
    pub fn device_mut(&mut self) -> &mut dyn BlockDevice {
        self.device.as_mut()
    }

    /// What the mount of the filesystem found out.
    pub fn mount_info(&self) -> Option<MountInfo> {
        self.mount_info
    }

    /// The number of data blocks the tree uses.
    pub fn used_blocks(&self) -> u64 {
        let mut used = 0;
        count_usage(&self.root, &mut used);
        used
    }

    /// The number of objects of the tree, the root included.
    pub fn inode_usage(&self) -> u32 {
        let mut count = 0;
        count_inodes(&self.root, &mut count);
        count
    }

    /// The number of data blocks of the medium, if it has a limit.
    pub fn data_block_limit(&self) -> Option<u64> {
        self.capacity.map(|capacity| capacity.data_blocks)
    }

    /// The timestamps of the object the path names.
    pub fn timestamps(&self, path: &str) -> Option<Timestamps> {
        let path = Path::parse(path).ok()?;
        self.find(&path).map(|node| node.timestamps())
    }

    /// The position of the descriptor in its file.
    pub fn position(&self, handle: FileHandle) -> Result<u64, FsError> {
        Ok(self.description(handle)?.position)
    }

    /// The size of the file the descriptor stands for.
    pub fn size_of(&self, handle: FileHandle) -> Result<u64, FsError> {
        let path = self.description(handle)?.path.clone();
        let node = self.find(&path).ok_or(FsError::NotFound)?;
        match node {
            Node::File { data, .. } => Ok(data.len() as u64),
            Node::Directory { .. } => Err(FsError::IsADirectory),
        }
    }

    /// The image of the tree, ready to be written into a device.
    pub fn image(&self) -> Vec<u8> {
        let image = self
            .build_image(None)
            .expect("an in-memory filesystem always builds its image");
        let mut bytes = Vec::with_capacity(image.blocks.len() * format::BLOCK_SIZE);
        for block in &image.blocks {
            bytes.extend_from_slice(block);
        }
        bytes
    }

    /// Install an image into the filesystem.
    ///
    /// The image is verified like a medium is read when it is mounted. A
    /// device of the filesystem receives the blocks.
    pub fn install_image(&mut self, image: &[u8]) -> Result<(), FsError> {
        if image.len() % format::BLOCK_SIZE != 0 || image.is_empty() {
            return Err(FsError::Corrupt);
        }
        let blocks = to_blocks(image);
        let superblock = format::Superblock::decode(&blocks[0]).map_err(format_error_to_fs)?;
        if superblock.block_count as usize != blocks.len() {
            return Err(FsError::Corrupt);
        }
        let loaded = format::load_blocks(&superblock, &blocks).map_err(format_error_to_fs)?;
        self.root = tree_from_loaded(&loaded)?;
        if self.medium == Medium::Disk {
            self.capacity = Some(Capacity {
                block_count: superblock.block_count,
                inode_count: superblock.inode_count,
                data_start: superblock.data_start,
                data_blocks: superblock.data_blocks as u64,
            });
            write_blocks(&mut self.device, &blocks)?;
            self.device.flush().map_err(|_| FsError::IoError)?;
            self.disk = blocks;
        }
        Ok(())
    }

    /// Write the tree back into the device.
    ///
    /// Only the blocks that changed are written. The data blocks and the
    /// metadata are written first and the superblock last: a medium that
    /// loses power during the write still carries the superblock of the
    /// previous tree. A filesystem on a memory medium has nothing to
    /// write.
    pub fn sync(&mut self) -> Result<(), FsError> {
        if !self.mounted {
            return Err(FsError::NotMounted);
        }
        if self.read_only {
            return Err(FsError::ReadOnly);
        }
        if self.medium == Medium::Memory {
            return Ok(());
        }
        let block_count = match self.capacity {
            Some(capacity) => capacity.block_count,
            None => return Err(FsError::Unsupported),
        };
        let (tree, directories) = self.collect_tree();
        let now = (self.clock)();
        let created = if self.created != 0 { self.created } else { now };
        let old = core::mem::take(&mut self.disk);
        let mut blocks: Vec<[u8; format::BLOCK_SIZE]> = Vec::with_capacity(old.len());
        let filled = Image::fill(
            &mut blocks,
            &tree,
            &directories,
            block_count,
            self.generation,
            created,
            format::STATE_DIRTY,
        );
        if let Err(error) = filled {
            self.disk = old;
            return Err(format_error_to_fs(error));
        }
        // Only the blocks that changed are written: the data blocks first,
        // the metadata next, the superblock last. A medium that loses power
        // during the write keeps the superblock of the old tree.
        let mut changed: Vec<usize> = Vec::new();
        for (index, block) in blocks.iter().enumerate() {
            if old.get(index) != Some(block) {
                changed.push(index);
            }
        }
        drop(old);
        if changed.len() == blocks.len() {
            write_blocks(&mut self.device, &blocks)?;
        } else {
            for index in changed.iter().copied().filter(|index| *index != 0) {
                write_fs_block(&mut self.device, index as u64, &blocks[index])?;
            }
            if changed.contains(&0) {
                write_fs_block(&mut self.device, 0, &blocks[0])?;
            }
        }
        self.disk = blocks;
        self.device.flush().map_err(|_| FsError::IoError)?;
        Ok(())
    }

    /// Build the image of the tree.
    ///
    /// `state` is the state the superblock of the image carries. A mounted
    /// filesystem writes [`format::STATE_DIRTY`]; a clean image uses
    /// [`format::STATE_CLEAN`].
    fn build_image(&self, state: Option<u32>) -> Result<Image, FsError> {
        let block_count = match self.capacity {
            Some(capacity) => capacity.block_count,
            None => {
                let needed = self.used_blocks() + 64;
                let mut blocks = 128u64;
                while blocks < needed {
                    blocks *= 2;
                }
                blocks
            }
        };
        let (tree, directories) = self.collect_tree();
        let now = (self.clock)();
        let created = if self.created != 0 { self.created } else { now };
        let mut blocks: Vec<[u8; format::BLOCK_SIZE]> = Vec::new();
        let superblock = Image::fill(
            &mut blocks,
            &tree,
            &directories,
            block_count,
            self.generation,
            created,
            state.unwrap_or(format::STATE_CLEAN),
        )
        .map_err(format_error_to_fs)?;
        Ok(Image { superblock, blocks })
    }

    /// Walk the tree and describe it as inodes, contents and directories.
    fn collect_tree(&self) -> (ImageTree, Vec<ImageDirectory>) {
        let now = (self.clock)();
        // Assign the numbers breadth first, in the order of the names.
        let mut nodes: Vec<&Node> = vec![&self.root];
        let mut parents: Vec<u32> = vec![0];
        let mut children: Vec<Vec<(String, u32)>> = Vec::new();
        let mut cursor = 1u32;
        let mut index = 0usize;
        while index < nodes.len() {
            let mut list: Vec<(String, u32)> = Vec::new();
            let mut child_nodes: Vec<(&Node, u32)> = Vec::new();
            if let Node::Directory { entries, .. } = nodes[index] {
                let mut names: Vec<&(String, Node)> = entries.iter().collect();
                names.sort_by(|left, right| left.0.cmp(&right.0));
                for (name, child) in names {
                    let number = cursor;
                    cursor += 1;
                    list.push((name.clone(), number));
                    child_nodes.push((child, number));
                }
            }
            children.push(list);
            for (child, number) in child_nodes {
                nodes.push(child);
                parents.push(index as u32);
                let _ = number;
            }
            index += 1;
        }
        let mut tree = ImageTree {
            inodes: Vec::with_capacity(nodes.len()),
            contents: Vec::with_capacity(nodes.len()),
        };
        let mut directories: Vec<ImageDirectory> = Vec::new();
        for (index, node) in nodes.iter().enumerate() {
            let parent = parents[index];
            let mut inode = inode_of(node, parent, now);
            if inode.kind == InodeKind::Directory {
                let subdirectories = children[index]
                    .iter()
                    .filter(|(name, _)| {
                        matches!(
                            node.entry(name),
                            Some(Node::Directory { .. })
                        )
                    })
                    .count() as u16;
                inode.links = 1 + subdirectories;
                let records = children[index]
                    .iter()
                    .map(|(name, number)| DirectoryRecord {
                        inode: *number,
                        kind: match node.entry(name) {
                            Some(Node::Directory { .. }) => InodeKind::Directory,
                            _ => InodeKind::File,
                        },
                        name: name.clone(),
                    })
                    .collect();
                directories.push(ImageDirectory {
                    inode: index as u32,
                    parent,
                    records,
                });
            }
            tree.inodes.push(inode);
            tree.contents.push(match node {
                Node::File { data, .. } => data.clone(),
                Node::Directory { .. } => Vec::new(),
            });
        }
        (tree, directories)
    }

    fn now(&self) -> u64 {
        (self.clock)()
    }

    /// The node the path names.
    fn find(&self, path: &Path) -> Option<&Node> {
        let mut node = &self.root;
        for component in path.components() {
            node = node.entry(component)?;
        }
        Some(node)
    }

    /// The node the path names, for writing.
    fn find_mut(&mut self, path: &Path) -> Option<&mut Node> {
        let mut node = &mut self.root;
        for component in path.components() {
            node = node.entry_mut(component)?;
        }
        Some(node)
    }

    /// The directory that holds the object the path names.
    fn find_parent_mut(&mut self, path: &Path) -> Option<&mut Node> {
        let parent = path.parent()?;
        self.find_mut(&parent)
    }

    fn handle(&self, handle: FileHandle) -> Result<&Handle, FsError> {
        self.handles
            .get(handle.0 as usize)
            .and_then(|slot| slot.as_ref())
            .ok_or(FsError::InvalidArgument)
    }

    fn handle_mut(&mut self, handle: FileHandle) -> Result<&mut Handle, FsError> {
        self.handles
            .get_mut(handle.0 as usize)
            .and_then(|slot| slot.as_mut())
            .ok_or(FsError::InvalidArgument)
    }

    /// The open file description a handle stands for.
    fn description(&self, handle: FileHandle) -> Result<&Description, FsError> {
        let entry = self.handle(handle)?;
        self.descriptions
            .get(entry.description as usize)
            .and_then(|slot| slot.as_ref())
            .ok_or(FsError::InvalidArgument)
    }

    /// The open file description a handle stands for, for writing.
    fn description_mut(&mut self, handle: FileHandle) -> Result<&mut Description, FsError> {
        let index = self.handle(handle)?.description as usize;
        self.descriptions
            .get_mut(index)
            .and_then(|slot| slot.as_mut())
            .ok_or(FsError::InvalidArgument)
    }

    fn free_description(&self) -> Result<u32, FsError> {
        for (index, slot) in self.descriptions.iter().enumerate() {
            if slot.is_none() {
                return Ok(index as u32);
            }
        }
        Err(FsError::TooManyOpenFiles)
    }

    fn free_handle(&mut self) -> Result<FileHandle, FsError> {
        for (index, slot) in self.handles.iter().enumerate() {
            if slot.is_none() {
                return Ok(FileHandle(index as u32));
            }
        }
        Err(FsError::TooManyOpenFiles)
    }

    /// Refuse a change when the filesystem is not writable.
    fn ensure_writable(&self) -> Result<(), FsError> {
        if !self.mounted {
            return Err(FsError::NotMounted);
        }
        if self.read_only {
            return Err(FsError::ReadOnly);
        }
        Ok(())
    }

    /// Check that the medium has room for more objects.
    fn check_space(&self, extra_blocks: u64, extra_inodes: u32) -> Result<(), FsError> {
        let Some(capacity) = self.capacity else {
            return Ok(());
        };
        let mut blocks = 0;
        count_usage(&self.root, &mut blocks);
        let mut inodes = 0;
        count_inodes(&self.root, &mut inodes);
        if inodes + extra_inodes > capacity.inode_count || blocks + extra_blocks > capacity.data_blocks {
            return Err(FsError::Full);
        }
        Ok(())
    }

    /// Check that a name can be stored on a medium.
    fn check_name(name: &str) -> Result<(), FsError> {
        if name.len() > format::NAME_MAX {
            return Err(FsError::InvalidArgument);
        }
        Ok(())
    }

    /// Mark the object the path names as changed.
    fn touch(&mut self, path: &Path) {
        let now = (self.clock)();
        if let Some(node) = self.find_mut(path) {
            node.timestamps_mut().modified = now;
        }
    }

    /// Take the device out of the filesystem.
    pub fn into_device(self) -> Box<dyn BlockDevice> {
        self.device
    }

    /// Read the superblock of the device and check the layout.
    fn read_superblock(&mut self) -> Result<(format::Superblock, Vec<[u8; format::BLOCK_SIZE]>), FsError> {
        let mut first = [0u8; format::BLOCK_SIZE];
        self.device
            .read_blocks(0, &mut first)
            .map_err(|_| FsError::IoError)?;
        let superblock = format::Superblock::decode(&first).map_err(format_error_to_fs)?;
        if (self.device.block_count() as u64) < superblock.block_count * format::SECTORS_PER_BLOCK as u64 {
            return Err(FsError::Corrupt);
        }
        // The blocks are read straight into the block array: the medium is
        // never held in memory twice.
        let mut blocks = vec![[0u8; format::BLOCK_SIZE]; superblock.block_count as usize];
        let bytes: &mut [u8] = blocks.as_flattened_mut();
        self.device
            .read_blocks(0, bytes)
            .map_err(|_| FsError::IoError)?;
        Ok((superblock, blocks))
    }

    /// Mount the device: read the medium, check it and mark it dirty.
    fn mount_disk(&mut self) -> Result<(), FsError> {
        let (superblock, mut on_disk) = self.read_superblock()?;
        let was_dirty = superblock.state == format::STATE_DIRTY;
        let loaded = format::load_blocks(&superblock, &on_disk).map_err(format_error_to_fs)?;
        let root = tree_from_loaded(&loaded)?;
        let generation = superblock.generation.wrapping_add(1);
        let mut dirty = superblock;
        dirty.state = format::STATE_DIRTY;
        dirty.generation = generation;
        on_disk[0] = dirty.encode();
        write_fs_block(&mut self.device, 0, &on_disk[0])?;
        self.device.flush().map_err(|_| FsError::IoError)?;
        self.root = root;
        self.disk = on_disk;
        self.capacity = Some(Capacity {
            block_count: superblock.block_count,
            inode_count: superblock.inode_count,
            data_start: superblock.data_start,
            data_blocks: superblock.data_blocks as u64,
        });
        self.generation = generation;
        self.created = superblock.created;
        self.mount_info = Some(MountInfo {
            medium: Medium::Disk,
            generation,
            recovered_from_dirty: was_dirty,
            lost_blocks: loaded.lost_blocks,
            data_blocks: superblock.data_blocks as u64,
            inode_count: superblock.inode_count,
        });
        self.mounted = true;
        Ok(())
    }
}

impl Default for MemFs {
    fn default() -> Self {
        Self::new()
    }
}

impl FileSystem for MemFs {
    fn mount(&mut self) -> Result<(), FsError> {
        if self.mounted {
            return Err(FsError::AlreadyExists);
        }
        if self.medium == Medium::Disk {
            return self.mount_disk();
        }
        self.mount_info = Some(MountInfo {
            medium: Medium::Memory,
            generation: 0,
            recovered_from_dirty: false,
            lost_blocks: 0,
            data_blocks: 0,
            inode_count: 0,
        });
        self.mounted = true;
        Ok(())
    }

    fn unmount(&mut self) -> Result<(), FsError> {
        if !self.mounted {
            return Err(FsError::NotMounted);
        }
        self.sync()?;
        if self.medium == Medium::Disk {
            // Mark the medium clean: the next mount knows that the tree was
            // closed in an orderly way.
            let mut clean = self.disk[0];
            let mut superblock = format::Superblock::decode(&clean).map_err(format_error_to_fs)?;
            superblock.state = format::STATE_CLEAN;
            clean = superblock.encode();
            write_fs_block(&mut self.device, 0, &clean)?;
            self.device.flush().map_err(|_| FsError::IoError)?;
            self.disk[0] = clean;
        }
        for slot in self.handles.iter_mut() {
            *slot = None;
        }
        for slot in self.descriptions.iter_mut() {
            *slot = None;
        }
        self.mounted = false;
        Ok(())
    }

    fn is_mounted(&self) -> bool {
        self.mounted
    }

    fn create_file(&mut self, path: &str, permissions: Permissions) -> Result<(), FsError> {
        self.ensure_writable()?;
        let path = Path::parse(path)?;
        if path.is_root() {
            return Err(FsError::InvalidArgument);
        }
        let name = path.file_name().ok_or(FsError::InvalidPath)?;
        Self::check_name(name)?;
        self.check_space(0, 1)?;
        let identity = self.identity;
        let now = self.now();
        let parent = self.find_parent_mut(&path).ok_or(FsError::NotFound)?;
        check_parent_write(&identity, parent)?;
        parent.insert(name, Node::new_file(permissions, now))?;
        parent.timestamps_mut().modified = now;
        Ok(())
    }

    fn create_dir(&mut self, path: &str, permissions: Permissions) -> Result<(), FsError> {
        self.ensure_writable()?;
        let path = Path::parse(path)?;
        if path.is_root() {
            return Err(FsError::AlreadyExists);
        }
        let name = path.file_name().ok_or(FsError::InvalidPath)?;
        Self::check_name(name)?;
        self.check_space(1, 1)?;
        let identity = self.identity;
        let now = self.now();
        let parent = self.find_parent_mut(&path).ok_or(FsError::NotFound)?;
        check_parent_write(&identity, parent)?;
        parent.insert(name, Node::new_directory(permissions, now))?;
        parent.timestamps_mut().modified = now;
        Ok(())
    }

    fn open(&mut self, path: &str, flags: OpenFlags) -> Result<FileHandle, FsError> {
        if !self.mounted {
            return Err(FsError::NotMounted);
        }
        let path = Path::parse(path)?;
        if path.is_root() {
            return Err(FsError::IsADirectory);
        }
        let changing = flags.write || flags.truncate || flags.create;
        if changing {
            self.ensure_writable()?;
        }
        if flags.exclusive && flags.create && self.find(&path).is_some() {
            return Err(FsError::AlreadyExists);
        }
        if self.find(&path).is_none() {
            if !flags.create {
                return Err(FsError::NotFound);
            }
            let name = path.file_name().ok_or(FsError::InvalidPath)?;
            Self::check_name(name)?;
            self.check_space(0, 1)?;
            let identity = self.identity;
            let uid = identity.uid as u32;
            let now = self.now();
            let parent = self.find_parent_mut(&path).ok_or(FsError::NotFound)?;
            check_parent_write(&identity, parent)?;
            parent.insert(
                name,
                Node::new_file(
                    Permissions {
                        owner: Owner::User(uid as u64),
                        read: true,
                        write: true,
                        execute: flags.execute,
                        world_read: false,
                        world_write: false,
                        world_execute: false,
                    },
                    now,
                ),
            )?;
            parent.timestamps_mut().modified = now;
        }
        let node = self.find(&path).ok_or(FsError::NotFound)?;
        if node.file_type() == FileType::Directory {
            return Err(FsError::IsADirectory);
        }
        let permissions = node.permissions();
        if flags.read && !permissions.allows(&self.identity, Access::Read) {
            return Err(FsError::PermissionDenied);
        }
        if flags.write && !permissions.allows(&self.identity, Access::Write) {
            return Err(FsError::PermissionDenied);
        }
        if flags.execute && !permissions.allows(&self.identity, Access::Execute) {
            return Err(FsError::PermissionDenied);
        }
        if flags.truncate {
            if let Some(Node::File { data, .. }) = self.find_mut(&path) {
                data.clear();
            }
            self.touch(&path);
        }
        let slot = self.free_handle()?;
        let description = self.free_description()?;
        self.descriptions[description as usize] = Some(Description {
            path,
            position: 0,
            refs: 1,
        });
        self.handles[slot.0 as usize] = Some(Handle { description, flags });
        Ok(slot)
    }

    fn close(&mut self, handle: FileHandle) -> Result<(), FsError> {
        if !self.mounted {
            return Err(FsError::NotMounted);
        }
        let description = match self.handles.get_mut(handle.0 as usize) {
            Some(slot) => slot.take().ok_or(FsError::InvalidArgument)?.description,
            None => return Err(FsError::InvalidArgument),
        };
        if let Some(entry) = self
            .descriptions
            .get_mut(description as usize)
            .and_then(|slot| slot.as_mut())
        {
            entry.refs = entry.refs.saturating_sub(1);
            if entry.refs == 0 {
                self.descriptions[description as usize] = None;
            }
        }
        Ok(())
    }

    fn duplicate(&mut self, handle: FileHandle) -> Result<FileHandle, FsError> {
        if !self.mounted {
            return Err(FsError::NotMounted);
        }
        let source = *self.handle(handle)?;
        let slot = self.free_handle()?;
        let entry = self
            .descriptions
            .get_mut(source.description as usize)
            .and_then(|slot| slot.as_mut())
            .ok_or(FsError::InvalidArgument)?;
        entry.refs = entry.refs.saturating_add(1);
        self.handles[slot.0 as usize] = Some(source);
        Ok(slot)
    }

    fn read(&mut self, handle: FileHandle, buffer: &mut [u8]) -> Result<usize, FsError> {
        if !self.mounted {
            return Err(FsError::NotMounted);
        }
        let (path, position) = {
            let entry = self.description(handle)?;
            (entry.path.clone(), entry.position)
        };
        if !self.handle(handle)?.flags.read {
            return Err(FsError::PermissionDenied);
        }
        let identity = self.identity;
        let now = self.now();
        let count = {
            let node = self.find(&path).ok_or(FsError::NotFound)?;
            let Node::File { data, permissions, .. } = node else {
                return Err(FsError::IsADirectory);
            };
            if !permissions.allows(&identity, Access::Read) {
                return Err(FsError::PermissionDenied);
            }
            let start = core::cmp::min(position as usize, data.len());
            let end = core::cmp::min(start + buffer.len(), data.len());
            let count = end - start;
            buffer[..count].copy_from_slice(&data[start..end]);
            count
        };
        self.description_mut(handle)?.position = position + count as u64;
        if count > 0 {
            if let Some(node) = self.find_mut(&path) {
                node.timestamps_mut().accessed = now;
            }
        }
        Ok(count)
    }

    fn write(&mut self, handle: FileHandle, buffer: &[u8]) -> Result<usize, FsError> {
        self.ensure_writable()?;
        let entry = *self.handle(handle)?;
        let (path, mut position) = {
            let description = self.description(handle)?;
            (description.path.clone(), description.position)
        };
        if entry.flags.append {
            position = self
                .find(&path)
                .and_then(|node| match node {
                    Node::File { data, .. } => Some(data.len() as u64),
                    _ => None,
                })
                .ok_or(FsError::IsADirectory)?;
        }
        if !entry.flags.write {
            return Err(FsError::PermissionDenied);
        }
        if position.checked_add(buffer.len() as u64).is_none() {
            return Err(FsError::InvalidArgument);
        }
        let identity = self.identity;
        let node = self.find(&path).ok_or(FsError::NotFound)?;
        let Node::File { data, permissions, .. } = node else {
            return Err(FsError::IsADirectory);
        };
        if !permissions.allows(&identity, Access::Write) {
            return Err(FsError::PermissionDenied);
        }
        let end = position as usize + buffer.len();
        if end as u64 > format::FILE_MAX {
            return Err(FsError::Full);
        }
        let blocks_before = (data.len() as u64).div_ceil(format::BLOCK_SIZE as u64);
        let blocks_after = (end as u64).div_ceil(format::BLOCK_SIZE as u64);
        self.check_space(blocks_after.saturating_sub(blocks_before), 0)?;
        let now = self.now();
        let node = self.find_mut(&path).ok_or(FsError::NotFound)?;
        let Node::File { data, timestamps, .. } = node else {
            return Err(FsError::IsADirectory);
        };
        if data.len() < end {
            data.resize(end, 0);
        }
        data[position as usize..end].copy_from_slice(buffer);
        timestamps.modified = now;
        self.description_mut(handle)?.position = end as u64;
        Ok(buffer.len())
    }

    fn seek(&mut self, handle: FileHandle, position: u64) -> Result<u64, FsError> {
        if !self.mounted {
            return Err(FsError::NotMounted);
        }
        if position > format::FILE_MAX {
            return Err(FsError::InvalidArgument);
        }
        self.description_mut(handle)?.position = position;
        Ok(position)
    }

    fn delete(&mut self, path: &str) -> Result<(), FsError> {
        self.ensure_writable()?;
        let path = Path::parse(path)?;
        if path.is_root() {
            return Err(FsError::PermissionDenied);
        }
        let name = path.file_name().ok_or(FsError::InvalidPath)?.to_string();
        let identity = self.identity;
        let now = self.now();
        let parent = self.find_parent_mut(&path).ok_or(FsError::NotFound)?;
        check_parent_write(&identity, parent)?;
        let Node::Directory { entries, .. } = parent else {
            return Err(FsError::NotADirectory);
        };
        let node = entries
            .iter()
            .find(|(entry_name, _)| *entry_name == name)
            .map(|(_, node)| node)
            .ok_or(FsError::NotFound)?;
        if let Node::Directory { entries, .. } = node {
            if !entries.is_empty() {
                return Err(FsError::NotEmpty);
            }
        }
        parent.remove(&name);
        parent.timestamps_mut().modified = now;
        Ok(())
    }

    fn read_dir(&mut self, path: &str) -> Result<Vec<DirEntry>, FsError> {
        if !self.mounted {
            return Err(FsError::NotMounted);
        }
        let path = Path::parse(path)?;
        let node = self.find(&path).ok_or(FsError::NotFound)?;
        let Node::Directory { entries, permissions, .. } = node else {
            return Err(FsError::NotADirectory);
        };
        if !permissions.allows(&self.identity, Access::Read) {
            return Err(FsError::PermissionDenied);
        }
        let mut entries: Vec<DirEntry> = entries
            .iter()
            .map(|(name, node)| DirEntry {
                name: name.clone(),
                file_type: node.file_type(),
            })
            .collect();
        entries.sort_by(|left, right| left.name.cmp(&right.name));
        Ok(entries)
    }

    fn stat(&mut self, path: &str) -> Result<FileMetadata, FsError> {
        if !self.mounted {
            return Err(FsError::NotMounted);
        }
        let path = Path::parse(path)?;
        let node = self.find(&path).ok_or(FsError::NotFound)?;
        let permissions = node.permissions();
        Ok(FileMetadata {
            file_type: node.file_type(),
            size: node.size(),
            owner: permissions.owner,
            permissions,
            timestamps: node.timestamps(),
        })
    }

    fn set_permissions(&mut self, path: &str, permissions: Permissions) -> Result<(), FsError> {
        self.ensure_writable()?;
        let path = Path::parse(path)?;
        let identity = self.identity;
        let now = self.now();
        let current = self
            .find(&path)
            .ok_or(FsError::NotFound)?
            .permissions()
            .owner;
        if identity.uid != 0 && !current.matches(&identity) {
            // Only the owner of an object, and the owner of the machine,
            // may change its permissions.
            return Err(FsError::PermissionDenied);
        }
        // The bits change; the owner stays. Only `chown` changes the owner.
        let mut updated = permissions;
        updated.owner = current;
        let node = self.find_mut(&path).ok_or(FsError::NotFound)?;
        *node.permissions_mut() = updated;
        node.timestamps_mut().modified = now;
        Ok(())
    }

    fn rename(&mut self, from: &str, to: &str) -> Result<(), FsError> {
        self.ensure_writable()?;
        let from_path = Path::parse(from)?;
        let to_path = Path::parse(to)?;
        if from_path.is_root() || to_path.is_root() {
            return Err(FsError::InvalidArgument);
        }
        if from_path == to_path {
            return Ok(());
        }
        if to_path.is_below(&from_path) {
            return Err(FsError::InvalidArgument);
        }
        let from_name = from_path.file_name().ok_or(FsError::InvalidPath)?.to_string();
        let to_name = to_path.file_name().ok_or(FsError::InvalidPath)?.to_string();
        Self::check_name(&to_name)?;
        let source = self.find(&from_path).ok_or(FsError::NotFound)?;
        let source_type = source.file_type();
        let destination_exists = self.find(&to_path).is_some();
        if let Some(destination) = self.find(&to_path) {
            if destination.file_type() == FileType::Directory && source_type != FileType::Directory {
                return Err(FsError::IsADirectory);
            }
            if source_type == FileType::Directory {
                if let Node::Directory { entries, .. } = destination {
                    if !entries.is_empty() {
                        return Err(FsError::NotEmpty);
                    }
                }
            }
        }
        let identity = self.identity;
        let now = self.now();
        {
            let parent = self.find_parent_mut(&from_path).ok_or(FsError::NotFound)?;
            check_parent_write(&identity, parent)?;
        }
        {
            let parent = self.find_parent_mut(&to_path).ok_or(FsError::NotFound)?;
            check_parent_write(&identity, parent)?;
        }
        let node = self
            .find_parent_mut(&from_path)
            .and_then(|parent| parent.remove(&from_name))
            .ok_or(FsError::NotFound)?;
        if destination_exists {
            let _ = self
                .find_parent_mut(&to_path)
                .and_then(|parent| parent.remove(&to_name));
        }
        let parent = self.find_parent_mut(&to_path).ok_or(FsError::NotFound)?;
        parent.insert(&to_name, node)?;
        parent.timestamps_mut().modified = now;
        Ok(())
    }

    fn set_owner(&mut self, path: &str, uid: u32, gid: u32) -> Result<(), FsError> {
        self.ensure_writable()?;
        let path = Path::parse(path)?;
        if self.identity.uid != 0 {
            // Only the owner of the machine may give an object away.
            return Err(FsError::PermissionDenied);
        }
        let now = self.now();
        let node = self.find_mut(&path).ok_or(FsError::NotFound)?;
        let owner = owner_from_ids(uid, gid, false);
        node.permissions_mut().owner = owner;
        node.timestamps_mut().modified = now;
        Ok(())
    }

    fn truncate(&mut self, handle: FileHandle, size: u64) -> Result<(), FsError> {
        self.ensure_writable()?;
        let path = {
            let entry = self.handle(handle)?;
            if !entry.flags.write {
                return Err(FsError::PermissionDenied);
            }
            self.description(handle)?.path.clone()
        };
        if size > format::FILE_MAX {
            return Err(FsError::Full);
        }
        let identity = self.identity;
        let blocks_before = {
            let node = self.find(&path).ok_or(FsError::NotFound)?;
            let Node::File { data, permissions, .. } = node else {
                return Err(FsError::IsADirectory);
            };
            if !permissions.allows(&identity, Access::Write) {
                return Err(FsError::PermissionDenied);
            }
            (data.len() as u64).div_ceil(format::BLOCK_SIZE as u64)
        };
        let blocks_after = size.div_ceil(format::BLOCK_SIZE as u64);
        self.check_space(blocks_after.saturating_sub(blocks_before), 0)?;
        let now = self.now();
        let node = self.find_mut(&path).ok_or(FsError::NotFound)?;
        let Node::File { data, timestamps, .. } = node else {
            return Err(FsError::IsADirectory);
        };
        data.resize(size as usize, 0);
        timestamps.modified = now;
        Ok(())
    }

    fn exists(&mut self, path: &str) -> bool {
        if !self.mounted {
            return false;
        }
        match Path::parse(path) {
            Ok(path) => self.find(&path).is_some(),
            Err(_) => false,
        }
    }

    fn open_handle_count(&self) -> usize {
        self.handles.iter().filter(|slot| slot.is_some()).count()
    }
}

// ---------------------------------------------------------------------------
// Conversions
// ---------------------------------------------------------------------------

/// Translate a format error into a filesystem error.
pub fn format_error_to_fs(error: FormatError) -> FsError {
    match error {
        FormatError::NotFormatted => FsError::NotFormatted,
        FormatError::ForeignMedium | FormatError::UnsupportedVersion(_) => FsError::Unsupported,
        FormatError::CorruptSuperblock
        | FormatError::InvalidLayout
        | FormatError::CorruptInode(_)
        | FormatError::CorruptRecord(_)
        | FormatError::CorruptData(_)
        | FormatError::DuplicateEntry
        | FormatError::InvalidStructure
        | FormatError::MediumTooSmall => FsError::Corrupt,
        FormatError::Full => FsError::Full,
        FormatError::IoError => FsError::IoError,
    }
}

/// Translate a block error into a filesystem error.
fn map_block_error(_error: BlockError) -> FsError {
    FsError::IoError
}

/// Split a byte buffer into blocks.
fn to_blocks(bytes: &[u8]) -> Vec<[u8; format::BLOCK_SIZE]> {
    bytes
        .chunks(format::BLOCK_SIZE)
        .map(|chunk| {
            let mut block = [0u8; format::BLOCK_SIZE];
            block[..chunk.len()].copy_from_slice(chunk);
            block
        })
        .collect()
}

/// Write one filesystem block into the device.
fn write_fs_block(
    device: &mut Box<dyn BlockDevice>,
    index: u64,
    block: &[u8; format::BLOCK_SIZE],
) -> Result<(), FsError> {
    device
        .write_blocks(index as usize * format::SECTORS_PER_BLOCK, block)
        .map_err(|_| FsError::IoError)
}

/// Write every block of an image into the device.
fn write_blocks(device: &mut Box<dyn BlockDevice>, blocks: &[[u8; format::BLOCK_SIZE]]) -> Result<(), FsError> {
    for (index, block) in blocks.iter().enumerate() {
        write_fs_block(device, index as u64, block)?;
    }
    device.flush().map_err(|_| FsError::IoError)
}

/// The identifiers of an owner.
fn owner_to_ids(owner: Owner) -> (u32, u32, bool) {
    match owner {
        Owner::System => (0, 0, true),
        Owner::User(uid) => (uid as u32, uid as u32, false),
        Owner::UserGroup { uid, gid } => (uid as u32, gid as u32, false),
    }
}

/// The owner described by its identifiers.
fn owner_from_ids(uid: u32, gid: u32, system: bool) -> Owner {
    if system {
        Owner::System
    } else if uid == gid {
        Owner::User(uid as u64)
    } else {
        Owner::UserGroup {
            uid: uid as u64,
            gid: gid as u64,
        }
    }
}

/// The inode of a node of the tree.
fn inode_of(node: &Node, parent: u32, _now: u64) -> Inode {
    let permissions = node.permissions();
    let (uid, gid, system) = owner_to_ids(permissions.owner);
    let kind = match node {
        Node::Directory { .. } => InodeKind::Directory,
        Node::File { .. } => InodeKind::File,
    };
    let timestamps = node.timestamps();
    let mut inode = Inode::new_file(uid, gid, 0, timestamps.created);
    inode.modified = timestamps.modified;
    inode.accessed = timestamps.accessed;
    inode.kind = kind;
    inode.system = system;
    inode.permission_bits = format::permission_bits(
        permissions.read, permissions.write, permissions.execute,
        permissions.world_read, permissions.world_write, permissions.world_execute,
    );
    inode.links = 1;
    inode.parent = parent;
    inode
}

/// The permissions of an inode.
fn permissions_of(inode: &Inode) -> Permissions {
    let (read, write, execute, world_read, world_write, world_execute) =
        format::permission_flags(inode.permission_bits);
    Permissions {
        owner: owner_from_ids(inode.uid, inode.gid, inode.system),
        read,
        write,
        execute,
        world_read,
        world_write,
        world_execute,
    }
}

/// Build the tree from the content of a medium.
fn tree_from_loaded(loaded: &LoadedTree) -> Result<Node, FsError> {
    let root = loaded.inodes.first().ok_or(FsError::Corrupt)?;
    if root.kind != InodeKind::Directory {
        return Err(FsError::Corrupt);
    }
    let mut directories: Vec<Option<&format::LoadedDirectory>> = vec![None; loaded.inodes.len()];
    for directory in &loaded.directories {
        let slot = directories
            .get_mut(directory.inode as usize)
            .ok_or(FsError::Corrupt)?;
        *slot = Some(directory);
    }
    build_node(loaded, &directories, 0, 0)
}

fn build_node(
    loaded: &LoadedTree,
    directories: &[Option<&format::LoadedDirectory>],
    number: u32,
    depth: usize,
) -> Result<Node, FsError> {
    if depth > 64 {
        return Err(FsError::Corrupt);
    }
    let inode = *loaded.inodes.get(number as usize).ok_or(FsError::Corrupt)?;
    let permissions = permissions_of(&inode);
    let timestamps = Timestamps {
        created: inode.created,
        modified: inode.modified,
        accessed: inode.accessed,
    };
    match inode.kind {
        InodeKind::File => Ok(Node::File {
            data: loaded.contents[number as usize].clone(),
            permissions,
            timestamps,
        }),
        InodeKind::Directory => {
            let directory = directories[number as usize].ok_or(FsError::Corrupt)?;
            let mut node = Node::Directory {
                entries: Vec::new(),
                permissions,
                timestamps,
            };
            for record in &directory.records {
                let child = build_node(loaded, directories, record.inode, depth + 1)?;
                node.insert(&record.name, child)?;
            }
            Ok(node)
        }
    }
}

/// The permission check of a parent directory.
fn check_parent_write(identity: &Identity, parent: &Node) -> Result<(), FsError> {
    match parent {
        Node::Directory { permissions, .. } => {
            if !permissions.allows(identity, Access::Write) {
                return Err(FsError::PermissionDenied);
            }
            Ok(())
        }
        Node::File { .. } => Err(FsError::NotADirectory),
    }
}

fn count_usage(node: &Node, used: &mut u64) {
    *used += node.data_blocks();
    if let Node::Directory { entries, .. } = node {
        for (_, child) in entries {
            count_usage(child, used);
        }
    }
}

fn count_inodes(node: &Node, count: &mut u32) {
    *count += 1;
    if let Node::Directory { entries, .. } = node {
        for (_, child) in entries {
            count_inodes(child, count);
        }
    }
}
