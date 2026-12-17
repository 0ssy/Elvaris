# Persistent storage (v1.1, Phase 7)

## Purpose

The kernel owns exactly one mounted filesystem. This document describes
how that filesystem chooses a medium, mounts it, formats it, unmounts it
and writes it back, and which rules the user programs can rely on. The
bytes of the medium are described in `filesystem-format.md`; the device
path is described in `block-device.md`, `virtio-block.md` and
`phase6-persistent-block-device.md`.

## Scope

- Medium selection: the UEFI boot disk is never used as the data disk.
- Boot-time mount rules: empty, foreign, damaged, unknown-version,
  read-only and missing media.
- Explicit format (`mkfs`), mount and unmount from user programs.
- The operations of the tree: create, open, close, read, write, seek,
  truncate, rename, unlink, mkdir, rmdir, readdir, stat, chmod, chown.
- Permissions and ownership, and how they survive a reboot.
- Flush and shutdown behavior.

## Non-goals

- Partitions, GPT parsing, multiple mounted filesystems at once.
- A root filesystem other than the one the kernel created at boot; the
  kernel always mounts at `/`.
- Asynchronous writeback, caching beyond the in-memory tree, quotas per
  user.
- Symbolic links, hard links, device files, pipes.

## Invariants

1. The kernel never writes to a medium that is not a filesystem of the
   kernel. An empty medium is formatted only when a program asks for it.
2. A mounted disk is marked dirty until it is unmounted cleanly. A medium
   that fails the structural check is never mounted.
3. A medium that fails to mount leaves the machine running with its files
   in memory.
4. A read-only filesystem refuses every change with `ReadOnly`.
5. A permission check is done on every operation that touches a file;
   the check uses the identity of the process that makes the system call.
6. Every failure is an error value. None of them panics.

## Contract

### Medium selection

The kernel enumerates PCI virtio block devices and skips the disk the
machine boots from (a device whose logical block 1 holds the GPT header
signature `EFI PART`). A candidate whose identification cannot be read is
skipped. The first remaining device is the data disk.

| Medium at boot | What the kernel does | Serial message |
|----------------|----------------------|----------------|
| Valid filesystem, clean | mounts it | `storage: the filesystem is on the disk` |
| Valid filesystem, dirty | mounts it, reports lost blocks, releases them on the next write | `storage: mounted: generation=N recovered_from_dirty=yes lost_blocks=N` |
| Valid filesystem, empty root | mounts it and installs the initial system | as above |
| Empty (all-zero superblock) | leaves it alone, files in memory | `the data disk is not formatted; it is left untouched` |
| Foreign | leaves it alone, files in memory | `the disk holds an unknown filesystem, left untouched` |
| Damaged or unknown version | leaves it alone, files in memory | `the data disk is damaged; ...` / `holds an unknown filesystem` |
| Read-only | installation fails, files in memory | `the disk refused the writes, files are in memory` |
| No data disk | files in memory | `the machine has no data disk` |
| Disk read fails | files in memory | `the data disk could not be read: ...` |

An in-memory filesystem is a `MemFs` whose device is memory. Its files
behave like those on a disk, but they do not survive a restart.

### Format (`mkfs`)

`mkfs` (syscall 38) formats the data disk with a fresh filesystem, mounts
it at `/` and installs the directories `/bin`, `/dev`, `/etc`, `/tmp` and
the initial userland. The old files of the disk are lost. Only a process
with user id 0 may call it, and only when it has no file descriptor open
(`Busy` otherwise). `MemFs::format` refuses a device with fewer than 16
blocks.

### Mount and unmount

`mount` (syscall 36) mounts the data disk again after `umount`. `umount`
(syscall 35) writes the tree back, marks the superblock clean, closes
every handle and leaves the filesystem unmounted; the next `mount` reads
it again. Only the owner of the machine may call them. A filesystem that
is already mounted cannot be mounted twice (`AlreadyExists`), and an
unmounted one cannot be unmounted (`NotMounted`).

### Operations

All operations are the methods of the `FileSystem` trait in
`Kernel/src/fs/mod.rs`, called by the system calls in
`Kernel/src/user/syscall.rs` and listed in `file-descriptors.md`.

| Operation | Behavior |
|-----------|----------|
| create file | `O_CREATE`, or `create_file`: the parent must exist and be writable; the name must be new |
| open | `O_RD`, `O_WR`, `O_RDWR`, `O_APPEND`, `O_EXCL`, `O_TRUNC`; a directory cannot be opened as a file |
| close | releases a handle once; a second close is `InvalidArgument` |
| read / write | at the shared position of the description; `Append` writes at the end of the file |
| seek | absolute position, clamped to the size on the next read |
| truncate | shrinks or zero-extends the file to a size; needs a writable handle |
| rename | moves an object inside the same filesystem; a directory may not move below itself |
| unlink | deletes a file; `rmdir` deletes an empty directory (`NotEmpty` otherwise) |
| mkdir | creates a directory; the parent must exist and be writable |
| readdir | lists the entries of a directory in creation order |
| stat | metadata: kind, size, owner, permissions, timestamps |
| chmod | changes the permission bits; the owner of the object or uid 0 |
| chown | changes the owner; only uid 0 |

### Permissions

An object has an owner and three flags: read, write and execute. The
owner is the system (usable by every process, subject to the flags), a
user id, or a user id and a group id. A process may use an object when
its user id matches the owner and the flag of the operation is set.
There are no separate group or other classes; the flags of the
`0o444`, `0o222`, `0o111` masks are set or cleared together.

- A process with user id 0 is the owner of the machine. It may change
  permissions and owners of every object and may format, mount and
  unmount the disk.
- Creating, deleting or renaming an entry needs write permission on the
  parent directory.
- `runas` (the `runas` program) gives up the identity of the process with
  `setuid`; a process that gave up its identity cannot get it back.

## State transitions

```text
             format / install
   empty ───────────────────▶ mounted (clean)
     │                            │ first change
     │ no program asks             ▼
     └──▶ left untouched        dirty (state = 1)
                                  │ sync / umount / shutdown
                                  ▼
                               clean (state = 0)

   mounted ──umount──▶ unmounted ──mount──▶ mounted (generation + 1)
   corrupt / foreign / unknown version ──▶ not mounted (left untouched)
```

## Error behavior

| Condition | Result |
|-----------|--------|
| Filesystem not mounted | `NotMounted` |
| Filesystem read-only | `ReadOnly` |
| Medium has no free block or inode | `Full` |
| Medium failed | `IoError` |
| Medium damaged | `Corrupt` |
| Medium not formatted | `NotFormatted` (never formatted automatically) |
| Operation not permitted | `PermissionDenied` |
| Object missing / existing | `NotFound` / `AlreadyExists` |
| Directory not empty | `NotEmpty` |
| Name too long, path invalid | `InvalidPath`, `InvalidArgument` |

## Test mapping

| Roadmap requirement | Test |
|---------------------|------|
| Create, open, close, read, write, seek, truncate | `fs::tests::a_file_can_be_created_and_found`, `a_file_can_be_written_and_read_back`, `the_position_of_a_file_moves_with_every_transfer`, `a_file_can_be_deleted` |
| Rename, unlink, mkdir, rmdir, readdir, stat | `a_rename_and_a_truncate_persist`, `a_directory_can_be_created_and_listed`, `a_directory_that_is_not_empty_cannot_be_deleted`, `a_file_cannot_be_listed_as_a_directory` |
| Permission change, ownership change | `the_permissions_of_an_object_can_be_changed`, `a_file_of_another_user_cannot_be_used`, `the_owner_and_the_permissions_persist` |
| Mount and unmount | `a_filesystem_can_be_unmounted_and_mounted_again`, `a_filesystem_cannot_be_mounted_twice` |
| Persistence across reboot | `a_formatted_medium_carries_its_tree_across_reboots`, `a_rename_and_a_truncate_persist`, `the_owner_and_the_permissions_persist` |
| Unclean shutdown | `a_synced_medium_survives_an_unclean_shutdown`, `a_dirty_medium_with_lost_blocks_is_repaired_on_mount` |
| Full disk | `a_full_medium_reports_full_and_keeps_the_files_it_has` |
| No silent format | `a_medium_is_never_formatted_silently`, `a_foreign_medium_is_not_touched`, `an_unknown_version_is_not_touched` |
| Read-only recovery | `a_read_only_filesystem_refuses_every_change` |
| QEMU: disk is mounted, survives reboot | `storage::a_data_disk_keeps_the_filesystem_across_reboots` |
| QEMU: read-only disk | `storage::a_read_only_data_disk_does_not_stop_the_boot` |
| QEMU: unknown disk | `storage::an_unknown_disk_is_never_formatted_silently` |
| QEMU: two-reboot persistence acceptance | `storage::files_and_permissions_survive_two_reboots` |

## Commands

```text
cargo test -p kernel --lib --target x86_64-unknown-linux-gnu -- --test-threads=1
cargo build -p os
cargo test --workspace --target x86_64-unknown-linux-gnu -- --test-threads=1
```

## Known limitations

- The tree is held in memory while mounted; a large disk is read in
  full at mount time.
- One filesystem, mounted at `/`.
- Contiguous file allocation; see `filesystem-format.md`.
- No journal: durability is only as good as the last sync.
- Times are timer ticks, not wall-clock time.

## Deferred work

- Journaling or copy-on-write, multiple filesystems, partitions.
- Quotas, device files, pipes, hard links.
- Background writeback.

## Exit criteria

- Data, permissions and the directory structure survive a reboot.
- A full disk is safe: it reports `Full` and keeps its files.
- Damage is detected and the medium is left untouched.
- A missing, read-only or unknown disk never stops the boot.
- The format and limitations are documented (`filesystem-format.md`).
