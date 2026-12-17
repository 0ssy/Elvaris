//! `dmesg`: write the newest bytes of the log of the kernel to the standard
//! output.
//!
//! Usage: `dmesg [-n count]`. `count` limits the number of bytes written,
//! counting from the end of the log.

#![no_std]
#![no_main]

use userland::commands::{CommandError, DMESG_BUFFER, DmesgLimit, EXIT_FAILURE, EXIT_SUCCESS, EXIT_USAGE, parse_dmesg};
use userland::{eprintln, STDOUT, errno};
const BUFFER: usize = DMESG_BUFFER;


fn user_main(arguments: &[&str]) -> i32 {
    let limit = match parse_dmesg(arguments) {
        Ok(DmesgLimit::All) => BUFFER,
        Ok(DmesgLimit::Bytes(count)) => count,
        Err(error) => {
            if error == CommandError::Usage {
                eprintln!("dmesg: usage: dmesg [-n count]");
            } else {
                eprintln!("dmesg: {}: {}", error.description(), arguments.get(1).copied().unwrap_or("?"));
            }
            return EXIT_USAGE;
        }
    };
    let mut buffer = [0u8; BUFFER];
    match userland::dmesg(&mut buffer) {
        Ok(count) => {
            let count = count.min(BUFFER);
            let start = count.saturating_sub(limit);
            let _ = userland::write(STDOUT, &buffer[start..count]);
            if count > 0 && buffer[count - 1] != b'\n' {
                let _ = userland::write(STDOUT, b"\n");
            }
            EXIT_SUCCESS
        }
        Err(error) => {
            eprintln!("dmesg: {}", errno::text(error));
            EXIT_FAILURE
        }
    }
}

userland::program!();
