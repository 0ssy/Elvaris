# Persistent storage

## Purpose

Phase 6 supplies the persistent block-device path used by the existing filesystem. It does not introduce a new filesystem format or a partition manager.

## Device selection

The kernel enumerates PCI virtio block devices. The UEFI boot image is not used as the writable data volume: the kernel checks logical block 1 for the eight-byte GPT header signature `EFI PART` and skips that device. A separate device without that signature may be used as the data disk. If a candidate cannot be read safely during identification, it is skipped rather than risking writes to the boot medium.

## Filesystem image

The current `MemFs` serializes its tree into the existing ELVFS1 image and stores that image in the first blocks of its selected `BlockDevice`. The filesystem image is bounded by `MAX_IMAGE_BLOCKS` (128 blocks). The device may be larger, but the filesystem does not yet use the remaining capacity.

On first use of an empty data disk, the kernel installs the initial directories and userland programs, then synchronizes the image. On later boots it reads and mounts the existing image instead of reinstalling the initial tree.

## Durability

A filesystem image write completes its block writes and then calls `BlockDevice::flush()`. The virtio driver submits VIRTIO_BLK_T_FLUSH only when VIRTIO_BLK_F_FLUSH was negotiated. When that feature is absent, the driver does not send an unsupported request.

The kernel also synchronizes the mounted filesystem before its normal shutdown path completes.

## QEMU validation

The persistent-storage integration test creates an isolated temporary data-disk image, boots Elvaris with that disk attached, and verifies that the initial filesystem is installed on the disk. It then boots again with the same disk image and verifies that the filesystem is mounted from disk without reinstalling the initial contents. QEMU firmware variable files are copied to a per-run temporary directory so test runs do not share mutable firmware state.

## Non-goals and limitations

- No partition table is created on the data disk; the filesystem image occupies its beginning.
- No GPT partition parsing, partition selection, journaling, recovery, or filesystem expansion is provided.
- The filesystem image remains limited to 128 logical blocks and is loaded into kernel memory.
- The driver remains synchronous, polling-based, and single-queue.

## Disks that are not a filesystem of the kernel (added in v1.1 Phase 6)

A disk that holds data the kernel does not understand is never formatted
silently: the mount fails, the kernel reports it on the serial console,
and the files of the machine stay in memory. A read-only disk refuses the
writes of the installation; the kernel then starts with its files in
memory and reports it.
