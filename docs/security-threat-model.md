# Elvaris native userland security threat model

## Assets

The protected assets are kernel memory and control flow; each process address space and process identity; open filesystem handles; executable images under `/bin`; service policy under `/etc/services`; persistent user files and metadata; and system availability during malformed input, failed services, and storage errors.

## Actors and trust boundaries

The kernel and UID 0 are privileged. A native user process is untrusted even when it is a built-in or service. Syscall arguments cross from user memory into kernel code and must be range-, length-, and overflow-checked before use. Filesystem path operations must enforce access on traversed directories and the target. A persistent data disk is untrusted input: it may be empty, foreign, damaged, read-only, stale, or interrupted during a write.

## Security objectives

1. A user cannot write system-owned binaries, service policy, or system directories.
2. A user can access an object only through owner rights or explicitly granted world rights; `/tmp` is the explicit shared writable directory.
3. A non-root process cannot gain UID 0 through `runas`/`setuid`, and malformed IDs cannot be partially stored or truncated.
4. Invalid pointers, lengths, handles, PIDs, paths, and executable images fail with an error rather than panicking or exposing uninitialized data.
5. Child exit, service retry, and resource cleanup stay bounded and a crashed service cannot bypass its restart limit.
6. Foreign, corrupt, read-only, and unknown disks are not silently formatted or overwritten.

## Implemented controls

`Owner::System` represents root ownership. `Permissions` carries separate owner and world bits for read, write, and execute/traverse. System programs allow world read/execute but deny world write; system directories allow world read/traverse but reserve writes for root; `/tmp` has explicit world write rights. Chmod preserves ownership; chown and privileged mount/format/identity operations are root-gated. UID/GID values are checked against the filesystem's 32-bit representation before state changes. The loader, storage layer, and syscall pointer validation retain their existing bounds and failure checks.

## Tests and limits

The assertions mapped to the controls are listed in `docs/phase11-security-review.md`. Targeted security tests pass, but the required userland and workspace suites have not been rerun after hardening, so the full security gate remains pending. This threat model does not claim group permissions, ACLs, symlink protection, package signatures, a complete syscall fuzzer, or fault injection at every allocation/device operation. Security depends on the active filesystem permission policy; tests must be rerun after changes to serialization or storage initialization.
