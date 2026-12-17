# Native ABI

Elvaris's native application boundary is the x86-64 `int 0x80` syscall ABI.
The complete stabilization contract is recorded in
[Phase 5 — Native Syscall and ABI Stabilization](./phase5-native-syscall-abi.md).

## Current x86-64 contract

- `RAX` contains the syscall number on entry and the result on return.
- `RDI`, `RSI`, `RDX`, and `RCX` contain the first four arguments.
- Successful results are non-negative `u64` values.
- Failures use two's-complement encoding: `u64::MAX - error + 1`.
- User pointers are validated against the caller's user address space before
  the kernel reads or writes them.
- File descriptors are process-local; descriptors 0–2 are standard input,
  output, and error, and filesystem descriptors begin at 3.
- Process IDs are opaque monotonic values and are not reused.
- Unknown syscall numbers are rejected and cannot enter an unlisted handler.
- Syscall 20, `abi_version`, reports the fixed native version record.

## Version record

`abi_version(buffer, length)` writes 32 bytes as four little-endian `u64`
fields: native API major, minor, patch, and trap ABI version. A buffer smaller
than 32 bytes or a non-writable user range returns `INVALID_ARGUMENT`.

The current values are:

- Native API: `1.0.0`
- Trap ABI: `1`
- Syscall vector: `0x80`

## Process calls

### 40 `wait_status` (Phase 9)

`wait_status(pid, buffer, length)`: wait for a child and write its
identifier and its exit status into `buffer` as two little-endian `u64`
values (16 bytes). `pid` 0 waits for any child. A buffer that is not 16
bytes or that is not a writable user range returns `INVALID_ARGUMENT`. A
process with no child returns `NOT_FOUND`; a child that the caller cannot
wait for returns `NOT_FOUND`.

### 41 `spawn_stdio` (Phase 10)

`spawn_stdio(path, path_length, arguments, arguments_length, record)`:
start a child whose descriptors 0, 1 and 2 are taken from the 24-byte
`record` of three little-endian `u64` values (`R8` points at it; the value
`u64::MAX` keeps the console). The record is validated (pointer and
length) before anything happens; an unknown descriptor returns
`INVALID_ARGUMENT`, a descriptor that the caller does not hold returns
`INVALID_ARGUMENT`, and no child is created in that case. The kernel
duplicates the filesystem handle of the parent for each descriptor before
the child exists, so a failure leaves the filesystem unchanged. A child
gets its own handles, which share the description (and therefore the
position in the file) with the descriptors of the parent. `spawn` (38) is
the same call with the three descriptors on the console.

`dup` of a console descriptor gives the lowest free descriptor of the
process (never replaces an existing one); `dup` of a file gives a new
handle that shares the description.

## Process lifecycle

The process lifecycle calls (`spawn`, `exec`, `wait`) are native operations with documented ownership and
blocking behavior: `spawn`, `exec`, `wait`, `get_pid`, and `get_ppid`. A child
has its own process resources, and an active child wait blocks according to the
scheduler contract rather than returning an invented status.

## Stability policy

Existing syscall numbers are never renumbered. New calls receive new numbers.
Removed calls remain reserved and return a documented unsupported or rejected
result instead of being reused. Breaking ABI changes require an ABI major
version change; compatible additions use a new syscall number and preserve all
existing argument and return conventions.

The ABI is native-first. POSIX, Linux, and Windows compatibility layers are
separate service-layer concerns and are not part of this contract.
