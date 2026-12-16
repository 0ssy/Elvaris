# Phase 5 — Native Syscall and ABI Stabilization

**Status: active.** Phase 4 resource accounting and ownership is complete and
pushed as `4258c6e`. Phase 5 freezes the native x86-64 syscall contract that
user programs, the SDK, package runtimes, and later persistent-storage work
will depend on.

## Objective

Make the native ABI explicit, versioned, validated, and regression-tested. A
user program must be able to determine the ABI version, invoke a documented
syscall with deterministic register and return-value semantics, distinguish
success from failure, and rely on stable pointer-validation and process-lifecycle
behavior.

The implementation remains native-first. Compatibility with POSIX, Linux, or
Windows is not part of this phase; those systems remain service-layer concerns.

## Scope

Phase 5 covers:

- the x86-64 `int 0x80` entry vector and System V register mapping;
- the complete syscall-number table, including reserved and unsupported
  numbers;
- stable success and failure return encoding;
- a version query and ABI-version constants;
- argument-width, pointer-validation, length, alignment, and overflow rules;
- file-descriptor and process-ID representation rules;
- syscall side-effect and blocking semantics;
- rejection behavior for unknown calls and invalid user pointers;
- native ABI metadata usable by the SDK and package runtime;
- host tests for pure ABI metadata and encoding rules;
- QEMU tests for version reporting, valid calls, invalid calls, pointer faults,
  and register/return-value behavior;
- documentation and a compatibility/deprecation policy.

## Non-goals

This phase does not add persistent block storage, a persistent filesystem,
new filesystem formats, asynchronous I/O, signals, shared libraries, a C ABI,
POSIX compatibility, Linux or Windows compatibility, ARM64 trap assembly, a
runtime linker, a desktop, graphics, a compositor, or application GUI APIs.

ARM64 must have a documented logical mapping, but its exception-vector and
trap-entry implementation remains deferred until the ARM64 platform phase.

## Frozen native contract

### Entry

- x86-64 user mode enters the kernel through `int 0x80` only.
- The IDT syscall gate is vector `0x80` with DPL 3.
- Other kernel interrupt and exception entries remain unavailable from ring 3.
- Interrupt entry preserves the documented `InterruptFrame` layout.
- The kernel returns through the existing interrupt/termination path without
  exposing kernel addresses or mutable kernel frames to userland.

### Registers

| Register | Meaning |
|---|---|
| `RAX` on entry | syscall number |
| `RDI` | argument 0 |
| `RSI` | argument 1 |
| `RDX` | argument 2 |
| `RCX` | argument 3 |
| `RAX` on return | result or two's-complement negative error |
|

Arguments are interpreted as 64-bit values. Pointers are user virtual
addresses, not physical addresses, and are never trusted without validation.

### Return values

- Success returns a non-negative `u64` result.
- Failure returns `u64::MAX - error + 1`, the two's-complement encoding of
  `-(error as isize)`.
- Error constants are positive, stable, and unique within the native ABI.
- A result is never overloaded with an error by sign ambiguity.
- Syscalls that produce no value return zero on success.

### Pointer and length rules

- Null is invalid for every non-zero-length user buffer.
- Zero-length operations are accepted only where the individual syscall says
  they are meaningful.
- `address + length` must not overflow.
- Every byte of the requested range must be mapped in the caller's address
  space with the required read/write permission.
- Kernel code copies or accesses user memory only after validation.
- Maximum lengths are explicit per syscall and return `INVALID_ARGUMENT` when
  exceeded.
- User pointers are never retained after the syscall returns.

### Stable identifiers

- File descriptors are process-local opaque integers; descriptors 0, 1, and 2
  are standard input, output, and error, and filesystem descriptors start at 3.
- Process IDs are opaque monotonic values and are not reused.
- A PID or descriptor from another process is invalid and must not expose
  another process's resource.

## Syscall table policy

The current numbers remain unchanged. Phase 5 may add only the ABI-version
query needed to make the contract discoverable; it must not renumber an
existing call.

| Number | Name | Phase-5 disposition |
|---:|---|---|
| 1 | `write` | stable |
| 2 | `exit` | stable |
| 3 | `open` | stable |
| 4 | `read` | stable |
| 5 | `getdents` | stable |
| 6 | `close` | stable |
| 7 | `stat` | stable |
| 8 | `exec` | stable |
| 9 | `meminfo` | stable |
| 10 | `procs` | stable |
| 11 | `shutdown` | privileged/native policy |
| 12 | `reboot` | privileged/native policy |
| 13 | `format_number` | stable |
| 14 | `wait` | stable blocking semantics |
| 15 | `get_pid` | stable |
| 16 | `get_ppid` | stable |
| 17 | `getuid` | stable |
| 18 | `getgid` | stable |
| 19 | `spawn` | stable blocking/non-blocking semantics documented |
| 20 | `abi_version` | Phase 5 addition |
|

Numbers not listed above remain rejected with the existing unknown-syscall
behavior. Future additions use new numbers only; removed calls remain reserved
and return a documented unsupported error rather than being reused.

## Ordered implementation slices

1. **Contract audit** — compare the syscall table, constants, dispatch, pointer
   checks, process semantics, SDK declarations, and documentation; identify
   contradictions before changing behavior.
2. **ABI metadata** — add one authoritative native ABI module containing the
   version, syscall numbers, error numbers, limits, descriptor rules, and
   pure encode/decode helpers.
3. **Version discovery** — implement `abi_version` with a fixed output format
   and expose the same values to host tests and native userland.
4. **Dispatch hardening** — ensure every table entry has deterministic argument
   validation and return behavior; preserve existing numbering and lifecycle
   semantics.
5. **Pointer/error boundary tests** — cover null, overflow, unmapped, read-only,
   writable, maximum-length, invalid-descriptor, foreign-PID, and unknown-call
   cases.
6. **SDK/runtime alignment** — update native declarations and metadata consumers
   without introducing a compatibility runtime or changing unrelated APIs.
7. **QEMU verification** — prove version discovery, normal calls, failures,
   unknown-call rejection, pointer isolation, and no resource-baseline drift.
8. **Release gate** — run host library tests, all existing integration tests,
   OS build, bare-metal build, diff review, documentation checks, commit, and
   push before Phase 6.

## Failure cases that must be covered

- unknown syscall number;
- reserved syscall number;
- ABI-version buffer too small or invalid;
- null pointer with non-zero length;
- pointer plus length overflow;
- unmapped user page;
- read-only buffer passed to a write-producing syscall;
- invalid or foreign file descriptor;
- invalid or foreign PID;
- maximum-length boundary and one-byte-over-limit behavior;
- failed filesystem or process operation preserving ownership and counters;
- nested `exec` restoring the caller's ABI-visible state;
- shutdown/reboot policy not bypassing authorization;
- no change to process, scheduler, frame, stack, handle, device, packet, or
  heap baselines after successful and failed calls.

## Exit criteria

Phase 5 is complete only when:

- one authoritative ABI contract is implemented and documented;
- syscall numbers are stable, unique, and tested;
- the ABI version is discoverable and tested;
- success/error encoding and all public error constants are tested;
- pointer, length, descriptor, PID, and overflow rules are enforced;
- native SDK/runtime metadata matches the kernel contract;
- normal, invalid, rejected, and faulting QEMU scenarios pass;
- resource snapshots remain at baseline after syscall exercises;
- kernel library and integration suites pass;
- `cargo build -p os` passes;
- the x86-64 bare-metal kernel build passes;
- `git diff --check` and complete diff review pass;
- the Phase 5 commit is pushed to `origin/v1.1-dev`.

Phase 6 — Persistent Block-Device Path — must not begin until every criterion
above is satisfied and the Phase 5 commit is confirmed on the remote branch.
