# Block-device contract

## Purpose

The block-device layer is the boundary between filesystem code and storage media. It exposes fixed-size logical blocks and does not expose PCI, virtqueues, or filesystem details to callers.

## Contract

- Logical block size is 512 bytes.
- A single-block read or write requires a buffer of exactly 512 bytes.
- Block indices are zero-based. An index greater than or equal to `block_count()` is rejected.
- Device capacity is reported in logical blocks; byte capacity is `block_size() * block_count()` with saturating arithmetic.
- Reads and writes are synchronous. The caller's buffer remains owned by the caller; the driver copies data through its DMA-visible request buffer.
- `flush()` asks a device to make completed writes durable. Devices without a negotiated flush operation may implement it as a no-op when their transport provides no flush request.
- A read-only device rejects writes with `BlockError::ReadOnly`.
- A failed or timed-out transport request is reported as `BlockError::IoError`; the driver must not reuse request memory while the device may still own it.

## Error behavior

The interface distinguishes out-of-range sectors, incorrect buffer sizes, I/O failures, unavailable devices, busy devices, and read-only media. Errors are returned to the caller; malformed requests must not panic or access memory outside their buffers.

## Current implementation limits

- The kernel uses 512-byte logical blocks.
- Requests are synchronous and polling-based; there is one outstanding request per virtqueue.
- There is no interrupt-driven completion, scatter/gather API, or multi-queue scheduling.
- The current filesystem uses the first 128 blocks at most; a larger disk can be attached, but the current filesystem image remains bounded by its own limit.
- Partition parsing is not part of the block-device interface. Storage discovery only distinguishes the UEFI boot disk from a separate data disk by checking the GPT header signature on LBA 1.

## Read-only and missing devices (added in v1.1 Phase 6)

A device that negotiated the virtio read-only feature refuses writes with
`BlockError::ReadOnly` before any request is sent. A device that cannot be
opened is skipped. The kernel boots in both cases, with its files in
memory when the disk cannot hold them.
