# Elvaris filesystem, on-disk format version 2

## Purpose

This document is the contract of the bytes of an Elvaris medium. It is
written for anyone who has to read a medium, write one, or trust one:
the kernel (`Kernel/src/fs/format.rs`), the host tests of the format, and a
future tool that formats or checks a disk from another machine.

The implementation that uses the format is described in
`persistent-storage.md`. The format itself does not know about processes,
descriptors or the console.

## Scope

- The layout of a medium: superblock, block bitmap, inode table, data
  checksum table, data blocks.
- The encoding of the superblock, an inode and a directory record.
- The rules that make a medium *this* filesystem, an *empty* medium, a
  *foreign* medium or a *damaged* medium.
- Integrity: CRC-32 checksums and the full structural check of a mount.

## Non-goals

- A journal, a write-ahead log, copy-on-write or snapshots.
- Extents, indirect blocks, sparse files: a file is one contiguous run of
  blocks.
- Symbolic links, hard links, device nodes, pipes and sockets.
- User, group and other permission classes: see *Permissions* below.
- Real-time clocks: times are timer ticks of the running kernel.
- More than one version in use. Version 1 (`ELVFS1`) was the in-memory image
  format of v1.0; version 2 is the format on disks.

## Invariants

1. Every number is little-endian. Every reserved byte is zero when written
   and ignored when read.
2. The first eight bytes of block 0 are `ELVFS2\0\0`. A medium whose first
   eight bytes differ is never written by the kernel.
3. Every structure carries a CRC-32 over its bytes with the checksum field
   set to zero. A structure whose checksum does not match is rejected; the
   kernel never uses a field it has not verified.
4. The block bitmap covers every block of the filesystem, the metadata
   blocks included. Bit *n* of byte *m* is block `m * 8 + n`; a set bit means
   the block is in use.
5. Every reachable inode is checked, every directory record is checked, and
   every data block is checked against its checksum when a medium is
   mounted. A tree that breaks a rule is not mounted.
6. The size of a file is at most `FILE_MAX` = (2^32 − 1) blocks × 4096 =
   17 592 186 040 320 bytes (16 GiB - 4 KiB, below the 32-bit block count limit); the block count is a 32-bit field.

## Data contract

### Medium layout

The filesystem works in blocks of 4096 bytes (`BLOCK_SIZE`). A block
device works in sectors of 512 bytes, so one block is eight sectors. Every
offset in the layout is in blocks.

| Block(s) | Content |
|----------|---------|
| 0 | Superblock |
| `bitmap_start` .. `bitmap_start + bitmap_blocks - 1` | Block bitmap, one bit per block |
| `inode_start` .. `inode_start + inode_blocks - 1` | Inode table, 128 bytes per inode, 32 inodes per block |
| `checksum_start` .. `checksum_start + checksum_blocks - 1` | CRC-32 of every data block, one `u32` per block, 1024 per block |
| `data_start` .. `block_count - 1` | File and directory data |

The layout is planned by `Superblock::plan`:

- `bitmap_blocks = ceil(block_count / 8 / 4096)`
- `inode_blocks = ceil(inodes / 32)` with `inodes = clamp(block_count / 8, 64, 4096)`
- `checksum_blocks = ceil(block_count / 1024)`
- `data_start = 1 + bitmap_blocks + inode_blocks + checksum_blocks`

A medium with fewer than 16 blocks, or with no data block left after the
metadata, is refused with `MediumTooSmall`.

### Superblock (block 0)

| Offset | Size | Field |
|--------|------|-------|
| 0x000 | 8 | Magic `ELVFS2\0\0` |
| 0x008 | 4 | Format version, `2` |
| 0x00C | 4 | Block size in bytes, `4096` |
| 0x010 | 8 | `block_count`: number of blocks of the filesystem |
| 0x018 | 8 | `bitmap_start` |
| 0x020 | 4 | `bitmap_blocks` |
| 0x024 | 8 | `inode_start` |
| 0x02C | 4 | `inode_blocks` |
| 0x030 | 4 | `inode_count` (slots in the inode table) |
| 0x034 | 4 | `root_inode`, always 0 |
| 0x038 | 8 | `checksum_start` |
| 0x040 | 4 | `checksum_blocks` |
| 0x044 | 8 | `data_start` |
| 0x04C | 4 | `data_blocks` |
| 0x050 | 4 | `state`: 0 = clean, 1 = mounted or left mounted (dirty) |
| 0x054 | 8 | `generation`: number of successful mounts |
| 0x05C | 8 | `created`: timer ticks at the moment of the format |
| 0x064 | 8 | Feature flags, must be zero |
| 0x3FC | 4 | CRC-32 of bytes 0x000..0x3FC |

Decoding rejects a checksum mismatch (`CorruptSuperblock`), a block size
other than 4096 or a non-zero feature flag (`InvalidLayout`), an
unsupported version (`UnsupportedVersion`), and any layout that does not
satisfy the equations of `Superblock::check` (`InvalidLayout`).

### Inode (128 bytes)

| Offset | Size | Field |
|--------|------|-------|
| 0x00 | 2 | Mode: `0x8000` file or `0x4000` directory, OR the permission bits |
| 0x02 | 2 | Flags: bit 0 = *system* object (owner of the machine), other bits must be zero |
| 0x04 | 2 | `links`: number of names of the object |
| 0x08 | 4 | Owner user id |
| 0x0C | 4 | Owner group id |
| 0x10 | 8 | Size in bytes |
| 0x18 | 8 | First data block, 0 when the object has no block |
| 0x20 | 4 | Number of data blocks |
| 0x28 | 8 | Created, timer ticks |
| 0x30 | 8 | Modified, timer ticks |
| 0x38 | 8 | Accessed, timer ticks |
| 0x40 | 4 | Parent inode number |
| 0x44 | 4 | Reserved, zero |
| 0x48 | 4 | CRC-32 of bytes 0x00..0x48 and 0x4C..0x80 |
| 0x4C | 52 | Reserved, zero |

An inode slot whose 128 bytes are all zero is free. Decoding rejects an
inode whose checksum does not match, whose kind is neither file nor
directory, whose link count is zero, whose size exceeds `FILE_MAX`, whose
block count differs from `ceil(size / 4096)`, whose directory size is not
a multiple of 4096, whose first block is zero while the block count is
not (or the other way round), or whose first block lies in the
superblock or the bitmap (`CorruptInode(n)`).

A file has one contiguous run of `block_count` blocks that starts at
`first_block`. A directory is a sequence of data blocks, each a table of
64 directory records.

### Directory record (64 bytes)

| Offset | Size | Field |
|--------|------|-------|
| 0x00 | 4 | Inode number, `0xFFFFFFFF` = free record |
| 0x04 | 2 | Length of the name in bytes |
| 0x06 | 1 | Kind: 1 = file, 2 = directory |
| 0x07 | 1 | Reserved, zero |
| 0x08 | 4 | CRC-32 of bytes 0x00..0x08 and 0x0C..0x40 |
| 0x0C | 52 | Name, UTF-8, at most 52 bytes (`NAME_MAX`) |

A record is decoded only if its checksum matches, its name is between 1
and 52 bytes of UTF-8, holds no `\0` or `/`, and is neither `.` nor `..`.
The names of `.` and `..` are implied by the format; they are not stored.

### Timestamps

Times are the timer ticks of the kernel that wrote them. They are useful
to order events within one boot and to see which object changed last;
they are not wall-clock dates, and a medium written by another kernel
cannot be compared with it.

### Permissions and ownership

The nine permission bits are stored as written by the caller but the
kernel models three permissions only: read, write and execute. A flag
sets or clears the bit in all three classes (`0o444`, `0o222`, `0o111`).
The owner is a user id and a group id. The *system* flag marks objects of
the machine itself, which the owner of the machine may use whatever the
ids say. The rules that use these fields are in `persistent-storage.md`.

### Free-space tracking

Free space is the number of zero bits of the bitmap that belong to the
data area. Allocation is contiguous and first-fit from `data_start`. A
block is allocated only when the free run is known to exist, so the write
of a file either succeeds or reports `Full` with the file unchanged.
Unused inode slots are the all-zero slots of the inode table.

### Endianness, reserved fields, unknown versions

All integers are little-endian. Reserved bytes must be zero when written
and are ignored when read. A medium with the magic `ELVFS2` and a version
other than 2 is refused (`UnsupportedVersion`) and never written. A
medium with another magic is classified by `classify_foreign`: all-zero
first block = *empty*, anything else = *foreign*.

## Error behavior

| Condition | Result |
|-----------|--------|
| Medium too small | `FormatError::MediumTooSmall` |
| Medium does not fit its superblock | `MediumTooSmall` on mount |
| Superblock checksum or layout wrong | `CorruptSuperblock`, `InvalidLayout` |
| Unknown version | `UnsupportedVersion` |
| Inode checksum or fields wrong | `CorruptInode(n)` |
| Record checksum, name or kind wrong | `CorruptRecord(n)` |
| Data block does not match its checksum | `CorruptData(block)` |
| Two records with the same name | `DuplicateEntry` |
| Inode referenced twice or a directory cycle | `InvalidStructure` |
| Device read or write fails | `IoError` |

All errors are values. None of them panics, and none of them writes to
the medium: the load path of `format::load` is read-only.

## Consistency and crash behavior

There is no journal. The exact guarantees are:

- A mounted filesystem has `state = 1` (dirty) in its superblock. A
  medium that was left mounted is dirty at the next mount.
- `MemFs::sync` builds the full image of the tree in memory, writes the
  data blocks first, then the metadata, and the superblock last, and calls
  `flush` on the device.
- A crash during a sync leaves the medium in the old state, in the new
  state, or in a state that the next mount rejects. It never leaves a
  medium that passes `format::load` with a structure the kernel does not
  expect.
- A dirty medium that passes the check is mounted, and the blocks it does
  not reference (lost blocks) are reported and released when the tree is
  written again.
- A medium that fails the check is not mounted. The kernel keeps its
  files in memory and reports the failure; it never repairs or formats a
  medium on its own.
- Changes are durable only after a sync: `sync`, `umount`, the end of the
  userland and the shutdown of the machine each write the tree back.

## Test mapping

Host tests, `cargo test -p kernel --lib --target x86_64-unknown-linux-gnu -- --test-threads=1`
(in `Kernel/src/fs/tests.rs`, module `fs::tests`, and `Kernel/src/fs/format.rs`, module `fs::format::tests`):

| Roadmap item | Test |
|--------------|------|
| Format round trip | `fs::format::tests::a_small_tree_round_trips`, `fs::tests::a_formatted_medium_carries_its_tree_across_reboots` |
| Image encode/decode | `fs::tests::the_image_of_a_filesystem_can_be_written_and_read_back`, `fs::tests::an_image_that_is_not_an_image_is_refused` |
| CRC-32 | `fs::format::tests::crc32_matches_the_known_values` |
| Dirty state | `fs::tests::a_medium_is_marked_dirty_while_it_is_mounted` |
| Unclean shutdown | `fs::tests::a_synced_medium_survives_an_unclean_shutdown` |
| Interrupted creation / format | `fs::tests::an_interrupted_format_leaves_a_medium_that_is_not_mounted` |
| Interrupted write | `fs::format::tests::a_damaged_data_block_is_detected`, `fs::tests::a_damaged_data_block_is_refused_on_mount` |
| Lost block | `fs::format::tests::a_lost_block_is_counted`, `fs::tests::a_dirty_medium_with_lost_blocks_is_repaired_on_mount` |
| Invalid superblock | `fs::format::tests::a_damaged_superblock_is_detected`, `fs::tests::a_damaged_superblock_is_refused` |
| Invalid record / duplicate entry | `fs::format::tests::a_damaged_record_is_detected`, `a_duplicate_name_is_refused`, `a_cycle_is_refused` |
| Invalid inode | `fs::format::tests::a_damaged_inode_is_detected`, `fs::tests::a_damaged_inode_is_refused_on_mount` |
| Full disk | `fs::format::tests::a_tree_that_does_not_fit_is_refused`, `fs::tests::a_full_medium_reports_full_and_keeps_the_files_it_has` |
| Foreign medium | `fs::format::tests::a_foreign_medium_is_recognized`, `fs::tests::a_foreign_medium_is_not_touched` |
| Empty medium | `fs::format::tests::an_empty_medium_is_not_formatted` |
| Unknown version | `fs::format::tests::an_unknown_version_is_refused`, `fs::tests::an_unknown_version_is_not_touched` |
| Medium too small | `fs::tests::a_medium_that_is_too_short_is_refused` |
| No silent format | `fs::tests::a_medium_is_never_formatted_silently` |
| Write only changed blocks | `fs::tests::a_sync_writes_only_the_blocks_that_changed` |
| Rename and truncate persist | `fs::tests::a_rename_and_a_truncate_persist` |
| Ownership and permissions persist | `fs::tests::the_owner_and_the_permissions_persist` |
| Timestamps persist | `fs::tests::the_timestamps_persist` |
| Read-only filesystem | `fs::tests::a_read_only_filesystem_refuses_every_change` |

QEMU tests, `Kernel/tests/storage.rs`: a data disk that keeps its tree
across boots, a read-only disk, a foreign disk that is left untouched,
and the persistence acceptance run described in `persistent-storage.md`.

## Known limitations

- Files are contiguous. A file that is truncated and extended, or a
  medium that fragments, can fail with `Full` even though the total free
  space would hold the file.
- There are no hard links. `links` is always 1.
- Times are timer ticks.
- The in-memory tree is held in the kernel heap while the filesystem is
  mounted; a medium is read into memory completely at mount.
- The checksum is CRC-32, not a cryptographic hash: it detects damage,
  not tampering.
- `generation` wraps after 2^64 mounts.

## Deferred work

- A journal or a copy-on-write scheme that gives atomic multi-block
  updates without the full-image sync.
- Fragmented files and large files (over 4 GiB, by extents).
- A host tool (`mkfs`, `fsck`) outside the kernel; the kernel already
  formats and checks, so the tool would share this code.
- Real-time clocks and a superblock mount count limit.

## Exit criteria

- Data, permissions, ownership and the directory structure survive a
  reboot (host tests and the QEMU acceptance run).
- A full disk reports `Full` and keeps the files it has.
- Damage is detected at mount, and a damaged medium is left untouched.
- A foreign medium, an empty medium and an unknown version are never
  written.
- The format and its limitations are documented (this file).
