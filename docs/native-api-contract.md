# Native API Contract (Phase 5)

## ABI
- System call ABI: x86-64 uses int 0x80 with System V registers (RAX number, RDI RSI RDX RCX args, RAX return). Negative = failure (two's complement of error code).
- Architecture in this phase: x86-64; ARM64 mapping is deferred until the
  architecture-portability phase.

## Native APIs
- Process/syscalls: write, exit, open, read, getdents, close, stat, exec, meminfo, procs, shutdown/reboot, format_number, wait, get_pid/get_ppid, getuid/getgid, abi_version
- Filesystem, networking, graphics, audio as documented
- Permissions enforced via SecurityIdentity/process permissions

## Versioning
- Native API version reported via constants (NATIVE_API_MAJOR/MINOR/PATCH, ABI_VERSION)
- `abi_version` is syscall 20 and writes a fixed 32-byte little-endian record
  containing those four version values.
- Deprecation/breaking change policy documented
- Compatibility shims as needed

## Stability Requirements
- API/ABI versioned and reported
- Smoke tests on x86-64 and ARM64
- Permission behavior stable
- Package/runtime behavior stable
