# Resource accounting and limits

This document records the current x86-64 kernel behavior. Phase 4 resource
accounting and ownership is complete; the ordered implementation contract and
final gate are in [phase4-resource-accounting.md](./phase4-resource-accounting.md).

## Snapshot

`process::resource_snapshot()` reports:

- Process table state: active processes, zombies, runnable and blocked entries,
  and child-status records.
- PMM allocated frames and frames owned by process address spaces.
- User stacks and their mapped pages, plus kernel execution stacks and their
  configured byte size.
- Process-owned open handles.
- Active device records and live network packet-buffer allocations/bytes.
- Kernel heap capacity and use when the heap has been initialized; these fields
  are `None` before initialization.

The values are diagnostic snapshots, not a transactional view across all
subsystems. `user_stack_pages` is included in `user_frames`; do not add these
values together. Heap usage is global and is not attributed to individual
processes.

## Ownership and cleanup

| Resource | Creator and owner | Release point and failure behavior |
|---|---|---|
| Process record and scheduler entry | Process registration; process table and scheduler | Reaping removes the record and detaches the scheduler entry. Capacity is shared by live processes and zombies. |
| Address-space frames | Address-space creation; owning process | Reaping calls address-space cleanup. Frames are tracked up to `MAX_OWNED_FRAMES`; failed releases remain tracked for retry and prevent the process record from being reaped. |
| User stack | Address-space creation; owning process | Four mapped pages are part of the process address space and are released with its tracked frames. |
| Kernel stack and saved frame | Execution-context creation; owning process | The context is deferred until it is safe to release, then dropped. Kernel stacks are 16 KiB per context. |
| File handle | Filesystem open, then registered in that process's resource table | Explicit close removes process ownership after filesystem close. Reaping retains handles whose close failed and keeps the zombie record so a later reap can retry. |
| Child status | Child exit/fault; retained in its zombie record while it has a parent | The parent wait/reap removes the child record. The process-table limit also bounds retained statuses. |
| Device record/handle | Device discovery and driver binding; kernel device manager | Handles are generation-checked and driver-owned, not process-owned. The snapshot reports active device records, not process device handles. |
| Network packet buffer | `PacketBuffer` constructor or `take`; buffer value | Allocation counters are incremented after allocation and decremented when the value is dropped. `release()` marks a buffer unavailable but its allocation remains until drop. |
| Kernel heap allocation | Kernel allocator; global kernel heap | Explicit deallocation returns blocks to the fixed heap. The heap is global and currently has no per-process quota. |
| Virtio request buffer | Virtio block-device initialization; device instance | One synchronous request buffer is reused per initialized device. `MAX_REQUEST_BUFFERS` documents this per-instance invariant. |

## Limits currently enforced

| Resource | Limit | Exhaustion behavior |
|---|---:|---|
| Process records, including zombies | `MAX_PROCESSES` (16) | Registration returns a capacity error; the caller must not leave a partial process registered. |
| Open handles per process | `MAX_RESOURCES` (8) | Handle registration fails; syscall open attempts to close the just-opened handle and reports the limit error. |
| Filesystem open handles | Filesystem-specific (currently 32) | Filesystem open returns its capacity error. |
| Tracked process address-space frames | `MAX_OWNED_FRAMES` (16) | Address-space creation returns an allocation error and rolls back frames allocated before failure. |
| User memory per address space | 16 tracked frames (64 KiB) | Address-space creation fails when mapping cannot fit in the frame-tracking budget and rolls back its partial allocations. |
| User stack | 4 pages per address space | Fixed at address-space construction; included in the address-space frame limit. |
| Kernel execution stack | 16 KiB per context; at most 16 process contexts | Bounded by process capacity; context creation must complete before a process is scheduled. |
| Runnable scheduler entries | `MAX_PROCESSES` (16) | Duplicate and over-capacity enqueue attempts are rejected. |
| Child-status records | At most `MAX_PROCESSES` (16) | Zombies occupy process-table slots until the parent reaps them; further registration is rejected at capacity. |
| Virtio request buffers | 1 per block-device instance | The same request buffer is reused for synchronous transfers. |
| Packet buffers | 256 live buffers and 512 KiB of backing storage | Constructors return `NoSpace`; dropping buffers releases the budget. A single buffer cannot exceed `MAX_PACKET_SIZE` plus headroom. |

Network queues have separate fixed entry limits in addition to the packet
allocation budget. Device handles are not exposed as process-owned resources,
and working-directory ownership is not implemented.

## Verification

The first Phase 4 slice hardens `ResourceTable`: duplicate handle registration
now has a distinct error from table capacity, occupied slots must be unique,
the stored count must match occupancy, unused slots are cleared, and host tests
exercise insertion, duplicate rejection, exact-once removal, and clearing.

Address-space cleanup now synchronizes the process-level `frames_owned` counter
after every cleanup attempt, including a failed attempt that leaves frames for
retry. Failure-injection tests cover one and multiple failed frame releases and
verify that successful releases are not lost and that a later retry clears the
remaining ownership.

The current process unit tests cover handle-table capacity and duplicate
protection, process resource snapshots, child-status cleanup, failed-frame
release retry tracking, scheduler resource baselines, process-creation failure,
execution-context allocation failure, filesystem-handle cleanup failure,
deferred-context capacity, and partial initialization rollback. QEMU scheduler
tests compare process, scheduler, frame, stack, handle, device,
packet-buffer, and heap snapshot fields, plus global filesystem-handle counts,
across normal and faulting children. Packet-buffer tests check allocation
count and byte counters return to baseline and enforce buffer capacity.

The final Phase 4 validation passed on 2026-12-14: 282 kernel library tests;
boot 1/1, heap 2/2, scheduler 3/3, user 2/2, userland 3/3, security 5/5,
and network 4/4 integration tests; the OS build; and the x86-64 bare-metal
kernel build. Address-space cleanup retains failed frame releases for retry,
while process reaping is refused until both frame and file-handle cleanup
succeeds.
