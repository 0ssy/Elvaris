# ABI Baseline (Phase 5)

## x86-64
- Calling: `int 0x80`, System V style registers (`RAX` syscall, `RDI`, `RSI`,
  `RDX`, `RCX` arguments)
- Return: `RAX` (non-negative success, two's-complement negative error)
- User pointers and lengths are validated before access
- Syscall 20, `abi_version`, reports native API `1.0.0` and trap ABI `1`
- The version record is four little-endian `u64` values, 32 bytes total
- Existing syscall numbers are stable and are never reused after removal

## ARM64
- Same logical ABI, different low-level entry mechanism remains deferred
- Architecture-independent APIs work consistently

## General
- Pointer width matches the architecture and alignment rules apply
- Error representation is consistent
- Version-record endianness is explicitly little-endian on x86-64; the logical
  ARM64 mapping remains documented until ARM64 trap entry is implemented
