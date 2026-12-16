# Virtio block driver

## Purpose and scope

The Phase 6 driver connects Elvaris to a QEMU modern virtio-blk PCI device. It provides synchronous 512-byte reads, writes, and flushes through one split virtqueue.

## Discovery and initialization

1. PCI enumeration identifies virtio block devices.
2. The transport locates the modern common, notification, and device-configuration capabilities and maps their BAR regions.
3. The driver requires the modern virtio VERSION_1 feature.
4. The driver negotiates only features it understands: read-only media and flush.
5. Queue zero must exist and have at least three descriptors, because each request uses a header, data, and status descriptor.
6. The device capacity is read as a 64-bit logical-block count and must fit in the kernel's addressable `usize` range and be nonzero.
7. The driver allocates physically contiguous queue memory and a request buffer, configures the queue, and marks the device ready.

## Request layout

Each request is a three-descriptor chain:

| Descriptor | Contents | Direction |
|---|---|---|
| 0 | 16-byte virtio-blk request header | Device reads |
| 1 | One 512-byte sector, or zero bytes for flush | Device reads for writes; device writes for reads |
| 2 | One-byte device status | Device writes |

The driver offers descriptor head zero and permits only one request to be outstanding. The used ring completion must identify head zero. A read must report 513 used bytes (512 data bytes plus status); a write or flush must report one status byte. A nonzero device status is an I/O error.

## Failure handling

- Missing modern capabilities, VERSION_1, or a usable queue prevents device initialization.
- A queue smaller than three descriptors is rejected.
- Out-of-range block indices and incorrectly sized buffers are rejected before submission.
- A timed-out request poisons the queue. The queue is not reused because the device may still own its descriptors and buffers.
- A completion naming an unexpected descriptor poisons the queue and is reported as an error.
- Read-only devices reject writes.
- Flush requests are submitted only when the device negotiated VIRTIO_BLK_F_FLUSH.

## Deliberate limits

The driver is polling-based, synchronous, single-queue, and single-request. Interrupts, multiple outstanding requests, queue reset/recovery, arbitrary transfer sizes, and non-512-byte logical sectors are outside this phase.

## Bring-up order (added in v1.1 Phase 6)

The driver resets the device (status 0, wait for the device to read 0)
before negotiating features, writes the queue size it uses, writes each
64-bit queue address as two 32-bit registers, and zeroes the descriptor
table, the available ring, the used ring and the request frame before it
enables the queue. The device starts reading the rings as soon as
DRIVER_OK is set, so stale memory would be read as a request.
