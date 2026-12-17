//! The stable, architecture-neutral portion of the native syscall ABI.
//!
//! The x86-64 trap entry remains `int 0x80`; this module contains the values
//! and pure encoding rules that userland and the kernel must agree on. Keeping
//! them separate from dispatch makes the contract host-testable.

/// Native API semantic major version.
pub const NATIVE_API_MAJOR: u32 = 1;
/// Native API semantic minor version.
pub const NATIVE_API_MINOR: u32 = 0;
/// Native API semantic patch version.
pub const NATIVE_API_PATCH: u32 = 0;
/// Native trap ABI version.
pub const ABI_VERSION: u32 = 1;

/// The x86-64 syscall interrupt vector.
pub const SYSCALL_VECTOR: u8 = 0x80;
/// The first stable syscall number.
pub const FIRST_SYSCALL: u64 = 1;
/// The last currently assigned syscall number.
///
/// The calls 1 to 20 are contiguous; calls 21 to 39 were assigned after
/// them, and call 40 by the Phase 9 supervisor. No existing call was ever
/// renumbered.
pub const LAST_SYSCALL: u64 = 41;
/// The syscall that reports this ABI's version record.
pub const SYS_ABI_VERSION: u64 = 20;

pub const SYS_WRITE: u64 = 1;
pub const SYS_EXIT: u64 = 2;
pub const SYS_OPEN: u64 = 3;
pub const SYS_READ: u64 = 4;
pub const SYS_GETDENTS: u64 = 5;
pub const SYS_CLOSE: u64 = 6;
pub const SYS_STAT: u64 = 7;
pub const SYS_EXEC: u64 = 8;
pub const SYS_MEMINFO: u64 = 9;
pub const SYS_PROCS: u64 = 10;
pub const SYS_SHUTDOWN: u64 = 11;
pub const SYS_REBOOT: u64 = 12;
pub const SYS_FORMAT_NUMBER: u64 = 13;
pub const SYS_WAIT: u64 = 14;
pub const SYS_GET_PID: u64 = 15;
pub const SYS_GET_PPID: u64 = 16;
pub const SYS_GETUID: u64 = 17;
pub const SYS_GETGID: u64 = 18;
pub const SYS_SPAWN: u64 = 19;
/// Phase 9: wait for any child and report which child exited.
pub const SYS_WAIT_STATUS: u64 = 40;
/// Phase 10: start a child with chosen standard descriptors.
pub const SYS_SPAWN_STDIO: u64 = 41;

/// The fixed serialized size of an ABI version record.
pub const VERSION_RECORD_SIZE: usize = 32;

/// Stable errors returned by the native ABI.
pub mod error {
    pub const NOT_FOUND: u64 = 1;
    pub const PERMISSION_DENIED: u64 = 2;
    pub const INVALID_ARGUMENT: u64 = 3;
    pub const IO: u64 = 4;
    pub const ALREADY_EXISTS: u64 = 5;
    pub const NOT_A_DIRECTORY: u64 = 6;
    pub const NOT_EMPTY: u64 = 7;
    pub const TOO_MANY_OPEN_FILES: u64 = 8;
    pub const NOT_MOUNTED: u64 = 9;
    pub const UNSUPPORTED: u64 = 10;
    pub const NO_MEMORY: u64 = 11;
}

/// Encode a native failure as the ABI's two's-complement `u64` value.
pub const fn failure(code: u64) -> u64 {
    u64::MAX - code + 1
}

/// Decode an ABI return value as an error number, if it is a failure.
pub const fn error_code(value: u64) -> Option<u64> {
    // A negative signed 64-bit result occupies the upper half of the u64
    // range. Successful syscall results therefore use the non-negative
    // signed range; values in the upper half are reserved for failures.
    if value < (1u64 << 63) {
        None
    } else {
        Some(u64::MAX - value + 1)
    }
}

/// Whether a syscall number is assigned by this ABI.
pub const fn is_assigned_syscall(number: u64) -> bool {
    matches!(
        number,
        SYS_WRITE
            | SYS_EXIT
            | SYS_OPEN
            | SYS_READ
            | SYS_GETDENTS
            | SYS_CLOSE
            | SYS_STAT
            | SYS_EXEC
            | SYS_MEMINFO
            | SYS_PROCS
            | SYS_SHUTDOWN
            | SYS_REBOOT
            | SYS_FORMAT_NUMBER
            | SYS_WAIT
            | SYS_GET_PID
            | SYS_GET_PPID
            | SYS_GETUID
            | SYS_GETGID
            | SYS_SPAWN
            | SYS_ABI_VERSION
            | SYS_WAIT_STATUS
            | SYS_SPAWN_STDIO
    )
}

/// Encode the version as four little-endian `u64` fields.
///
/// The fixed layout is: native major, native minor, native patch, ABI version.
pub fn encode_version(output: &mut [u8]) -> Result<(), VersionEncodeError> {
    if output.len() < VERSION_RECORD_SIZE {
        return Err(VersionEncodeError::BufferTooSmall);
    }
    let values = [
        NATIVE_API_MAJOR as u64,
        NATIVE_API_MINOR as u64,
        NATIVE_API_PATCH as u64,
        ABI_VERSION as u64,
    ];
    for (index, value) in values.into_iter().enumerate() {
        let start = index * 8;
        output[start..start + 8].copy_from_slice(&value.to_le_bytes());
    }
    Ok(())
}

/// Errors from version-record serialization.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VersionEncodeError {
    /// The caller did not provide the complete fixed-size record.
    BufferTooSmall,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn syscall_numbers_are_unique_and_assigned() {
        // The first block is contiguous from 1 to 20; call 40 was assigned
        // later and did not renumber any existing call.
        let numbers = [
            SYS_WRITE,
            SYS_EXIT,
            SYS_OPEN,
            SYS_READ,
            SYS_GETDENTS,
            SYS_CLOSE,
            SYS_STAT,
            SYS_EXEC,
            SYS_MEMINFO,
            SYS_PROCS,
            SYS_SHUTDOWN,
            SYS_REBOOT,
            SYS_FORMAT_NUMBER,
            SYS_WAIT,
            SYS_GET_PID,
            SYS_GET_PPID,
            SYS_GETUID,
            SYS_GETGID,
            SYS_SPAWN,
            SYS_ABI_VERSION,
            SYS_WAIT_STATUS,
            SYS_SPAWN_STDIO,
        ];
        for index in 0..20 {
            assert_eq!(numbers[index], (index + 1) as u64);
        }
        assert_eq!(numbers[20], 40);
        for (index, number) in numbers.iter().enumerate() {
            assert!(is_assigned_syscall(*number));
            assert!(!numbers[..index].contains(number), "syscall {} is listed twice", number);
        }
        assert_eq!(*numbers.last().unwrap(), LAST_SYSCALL);
        // The stable portion of the ABI lists the calls 1 to 20 and 40; the
        // calls 21 to 39 are assigned by the kernel dispatch only.
        assert!(!is_assigned_syscall(21) && !is_assigned_syscall(39));
        assert!(!is_assigned_syscall(0));
        assert!(!is_assigned_syscall(42));
        assert!(!is_assigned_syscall(u64::MAX));
    }

    #[test]
    fn failure_encoding_round_trips_known_errors() {
        for code in [error::NOT_FOUND, error::INVALID_ARGUMENT, error::NO_MEMORY] {
            let encoded = failure(code);
            assert_eq!(error_code(encoded), Some(code));
        }
        assert_eq!(error_code(0), None);
        assert_eq!(error_code(42), None);
    }

    #[test]
    fn version_record_has_a_fixed_little_endian_layout() {
        let mut bytes = [0xA5u8; VERSION_RECORD_SIZE];
        encode_version(&mut bytes).expect("the complete record fits");
        assert_eq!(u64::from_le_bytes(bytes[0..8].try_into().unwrap()), NATIVE_API_MAJOR as u64);
        assert_eq!(u64::from_le_bytes(bytes[8..16].try_into().unwrap()), NATIVE_API_MINOR as u64);
        assert_eq!(u64::from_le_bytes(bytes[16..24].try_into().unwrap()), NATIVE_API_PATCH as u64);
        assert_eq!(u64::from_le_bytes(bytes[24..32].try_into().unwrap()), ABI_VERSION as u64);
    }

    #[test]
    fn version_record_rejects_short_buffers_without_writing() {
        let mut bytes = [0xA5u8; VERSION_RECORD_SIZE - 1];
        assert_eq!(encode_version(&mut bytes), Err(VersionEncodeError::BufferTooSmall));
        assert!(bytes.iter().all(|byte| *byte == 0xA5));
    }
}
