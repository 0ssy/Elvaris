# Phase 11: security review and hardening

## Review status

The code hardening described below is implemented. Targeted security, identity, user, storage and package checks pass, but the full Phase 11 exit gate has not been completed after these changes; Phase 11 is not claimed as fully gate-complete. Security claims are limited to the behaviors and tests listed here.

## Findings and mitigations

| Threat / affected boundary | Mitigation in this phase | Test evidence |
| --- | --- | --- |
| Any UID could match `Owner::System`; system files using the write bit were therefore writable by all identities. | `Owner::System` now matches UID 0. `Permissions` stores owner and world read/write/execute independently. Programs are world-readable/executable but not world-writable; system files are root-writable; system directories are traversable/listable but root-writable; `/tmp` remains world-writable. | New `Kernel/tests/security.rs` permission-policy tests; filesystem permission persistence unit test; existing QEMU userland permission test. |
| A chmod request could inadvertently change ownership while changing mode. | `MemFs::set_permissions` preserves the existing owner; only the root-only `set_owner` path changes ownership. | `the_owner_and_the_permissions_persist` and the persistence/reboot integration test. |
| UID/GID values wider than the persistent filesystem representation could be accepted and truncated. | `setuid` rejects values above `u32::MAX`; `process::set_identity` independently validates both values before taking or mutating the process table. | New process unit test checks rejection and verifies both old credentials remain unchanged; new security test checks the valid ID boundary. |
| Ordinary users could write into the system directory tree. | Root and system directories provide world read/traverse only; `/tmp` is explicitly writable by all identities. | New host permission tests; system-userland QEMU regressions are part of the gate. |

## Review areas

- **Identity and credentials:** child identity inheritance is covered by the existing process tests. The process identity setter rejects unrepresentable values before any update. The syscall checks root before applying a new identity. Failed syscall paths and authorization policy are covered by the existing security/user tests plus the new range test.
- **Filesystem authorization:** owner and world rights are distinct for read, write and execute/traverse. Root-only system ownership, non-owner denial, protected program writes, and `/tmp` behavior have explicit host tests. Filesystem metadata round-trips through the persistent image test.
- **Syscall boundary:** existing pointer-range, overflow, invalid-handle, and ABI-number tests remain in scope. The Phase 10 `spawn_stdio` record validation tests remain relevant. This phase does not claim exhaustive fuzzing of every syscall argument combination.
- **Process and service isolation:** existing child/reap, orphan, service-restart-limit and failed-service tests cover lifecycle cleanup and retry bounds. The Phase 11 changes do not alter those paths.
- **Executable loading and packages:** existing loader rejection tests cover invalid program images and the package suite remains in the gate. Package-signature verification is not implemented and is not claimed.
- **Failure injection:** heap exhaustion, filesystem-full, corrupt-medium, read-only-medium, failed service and invalid executable cases exist in their respective suites. Fault injection for every allocator, block-device operation, handle-allocation stage and sync failure is not present; this remains a limitation, not a passing claim.

## Commands and results

Required Phase 11 gate:

```text
cargo test -p kernel --lib security -- --test-threads=1
cargo test -p kernel --test security -- --test-threads=1
cargo test -p kernel --test user -- --test-threads=1
cargo test -p kernel --test userland -- --test-threads=1
cargo test -p kernel --test storage -- --test-threads=1
cargo test -p packages -- --test-threads=1
cargo test --workspace -- --test-threads=1
cargo build -p os
cargo build -p kernel --target x86_64-unknown-none --features bare
git diff --check
```

**Results recorded (targeted, not the complete gate):** `cargo test -p kernel --lib unrepresentable_identity -- --test-threads=1` passed (1/1); `cargo test -p kernel --test security -- --test-threads=1` passed (8/8); `cargo test -p kernel --test user -- --test-threads=1` passed (2/2); `cargo test -p kernel --test storage -- --test-threads=1` passed (3/3); `cargo test -p packages -- --test-threads=1` passed (18/18); `cargo build -p os`, the bare-kernel build, and `git diff --check` passed. The required `cargo test -p kernel --test userland` and post-hardening `cargo test --workspace` were not rerun; the earlier Phase 10 workspace pass predates Phase 11 and is not counted as a Phase 11 pass. Phase 11 remains incomplete until the complete gate succeeds.

## Remaining limitations

The permission model currently has owner and world rights but no group access classes or ACLs. Symlinks are not implemented. Identity values are limited to the 32-bit on-disk owner fields. The filesystem permission test suite is not a formal proof of path-traversal safety, and this phase does not claim a complete syscall fuzzer or exhaustive hardware-failure injection.
