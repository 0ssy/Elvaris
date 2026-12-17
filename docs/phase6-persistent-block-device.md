# Phase 6 — Persistent Block Device

## Purpose

Phase 6 connects the kernel to a real persistent block device, the QEMU
virtio-blk disk, and gives the filesystem a block interface whose contract
is written down. The filesystem that uses the disk is described in
`persistent-storage.md`; this document covers the device path itself.

## Scope

- PCI discovery of virtio-blk devices and the modern (version 1.0) virtio
  PCI interface.
- Feature negotiation, one split virtqueue, synchronous requests.
- Read, write and flush requests with finite timeouts.
- Device reset at open time and controlled failure after a fault.

## Non-goals

- Interrupt-driven I/O, multiple outstanding requests, multiple queues.
- Non-512-byte logical blocks, discard and write-zeroes.
- Partition tables on the data disk.

## Invariants

1. The driver never writes to the disk the machine boots from: a device
   whose logical block 1 holds the GPT signature `EFI PART` is skipped.
2. A queue holds one request at a time. A second caller gets
   `VirtioError::Busy` instead of overwriting descriptors the device may
   be reading.
3. A request that times out, or whose completion is malformed, poisons the
   queue: no later request is sent through it, so the kernel never touches
   buffers the device may still own.
4. A read-only device (VIRTIO_BLK_F_RO) refuses writes before a request is
   submitted.
5. Every failure is an error value; the driver does not panic.

## Contract

| Property | Value |
|----------|-------|
| Block size | 512 bytes, fixed (`block::BLOCK_SIZE`) |
| Sector numbering | LBA 0 is the first block; block `i` is at byte `i * 512` |
| Capacity | `config.capacity` sectors, reported by the device |
| Read | Reads exactly one block into a 512-byte buffer |
| Write | Writes exactly one block from a 512-byte buffer |
| Flush | VIRTIO_BLK_T_FLUSH, only when the device negotiated it |
| Alignment | Buffers are kernel pages; the device sees physical addresses |
| Transfer limit | One descriptor chain of at most three buffers |
| Completion | The used ring names descriptor head 0; the status byte is 0 |
| Timeout | A bounded spin loop; on expiry the queue is poisoned |
| Synchronization | One request in flight, `fence(SeqCst)` around the available ring |
| Availability | `initialize` falls back to memory when no disk is usable |
| Read-only | Writes fail with `BlockError::ReadOnly`; boot continues |

## Device bring-up (what the driver does, in order)

1. Map the BARs and find the modern capabilities (common, notify, ISR,
   device configuration).
2. Reset: write status 0 and wait until the device reads back 0. Firmware
   has already used the boot disk, so the device may be in driver-ready
   state with stale queue state.
3. Negotiate VERSION_1 plus the wanted features; refuse a device without
   VERSION_1.
4. Allocate the queue (descriptor table, available ring, used ring) in
   physically contiguous frames, zero it, write the queue size and the
   64-bit addresses as two 32-bit registers, then enable the queue.
5. Set DRIVER_OK. The device may start reading the rings at that moment,
   which is why they are zeroed in step 4.
6. Allocate and zero the request frame (header, data, status).

The rings are accessed through the physical memory direct map, but the
device receives their physical addresses.

## Error behavior

| Condition | Result |
|-----------|--------|
| No modern capabilities or VERSION_1 | `NoCapabilities`, `NoModernInterface`; device skipped |
| Features refused | `FeaturesRefused` |
| No queue or queue smaller than 3 | `NoQueue`, `QueueTooSmall` |
| Device does not accept a reset | `ResetTimeout` |
| Device never completes a request | `Timeout`; queue poisoned |
| Completion names another descriptor | `InvalidCompletion`; queue poisoned |
| Request after a poison | `QueueFailed` |
| Second request while one is in flight | `Busy` |
| Write on a read-only device | `BlockError::ReadOnly` |
| Block index outside the capacity | `BlockError::OutOfRange` |
| Buffer of the wrong length | `BlockError::BadBufferSize` |

## Failure of the disk at boot

The boot never stops because of the disk:

- An empty disk gets the system installed.
- A disk with data that is not a filesystem of the kernel is left
  untouched and the kernel keeps its files in memory
  (`the disk holds an unknown filesystem, left untouched`).
- A read-only disk refuses the writes of the installation; the kernel
  starts with its files in memory (`the disk refused the writes, files are
  in memory`).
- A disk that cannot be opened is skipped.

## Test mapping

| Roadmap test | Test |
|--------------|------|
| Known-sector write/read round trip | `block::tests::a_block_can_be_written_and_read_back`, `storage::a_data_disk_keeps_the_filesystem_across_reboots` (QEMU) |
| Invalid sector | `block::tests::a_block_out_of_range_is_refused` |
| Unaligned request | `block::tests::a_buffer_of_the_wrong_length_is_refused` |
| Missing device | `boot::boot_exits_with_success_code_and_markers` (no data disk) |
| Device error | `virtio::tests::a_completion_of_another_descriptor_is_refused` |
| Queue exhaustion | `virtio::tests::a_second_request_is_refused_while_one_is_on_its_way` |
| Timeout | `virtio::tests::a_device_that_never_answers_times_out_and_poisons_the_queue` |
| Read-only mode | `storage::a_read_only_data_disk_does_not_stop_the_boot` (QEMU) |
| Reset | device reset at open; `ResetTimeout` is reported |
| Interrupted request | `virtio::tests::a_device_that_never_answers_times_out_and_poisons_the_queue` |
| No kernel corruption after failure | poisoned queue refuses further requests; `an_unknown_disk_is_never_formatted_silently` compares the disk bytes |
| No silent format of unknown data | `storage::an_unknown_disk_is_never_formatted_silently` (QEMU) |

## Commands

```
cargo build -p os
cargo test --workspace --target x86_64-unknown-linux-gnu -- --test-threads=1
```

QEMU tests use a temporary disk and a temporary copy of the firmware
variables per run, and finite timeouts.

## Known limitations

- The driver is polling-based and synchronous.
- A poisoned queue is never reset and retried; the filesystem falls back
  to memory or refuses further writes.
- Timeouts are spin-loop counts, not wall-clock times.

## Deferred work

- Interrupts, multiple queues, reset and retry after a fault.
- Partitions and large disks.

## Exit criteria

- Device discovery works in QEMU.
- Read/write round trip passes.
- Invalid operations fail safely.
- Timeouts are finite.
- Device failure is diagnosable.
- Storage tests are isolated from other QEMU tests.
