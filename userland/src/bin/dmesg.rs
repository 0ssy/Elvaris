//! `dmesg`: write the newest bytes of the log of the kernel to the standard
//! output.
//!
//! Usage: `dmesg [-n count]`. `count` limits the number of bytes written,
//! counting from the end of the log.

#![no_std]
#![no_main]

use userland::{eprintln, STDOUT, errno, parse_number};

const BUFFER: usize = 4096;

fn user_main(arguments: &[&str]) -> i32 {
    let mut limit = BUFFER;
    if arguments.len() >= 2 && arguments[0] == "-n" {
        match parse_number(arguments[1]) {
            Some(value) if value > 0 => limit = (value as usize).min(BUFFER),
            _ => {
                eprintln!("dmesg: {}: not a number of bytes", arguments[1]);
                return 2;
            }
        }
    }
    let mut buffer = [0u8; BUFFER];
    match userland::dmesg(&mut buffer) {
        Ok(count) => {
            let count = count.min(limit);
            let _ = userland::write(STDOUT, &buffer[count.saturating_sub(limit)..count]);
            if count > 0 && buffer[count - 1] != b'\n' {
                let _ = userland::write(STDOUT, b"\n");
            }
            0
        }
        Err(error) => {
            eprintln!("dmesg: {}", errno::text(error));
            1
        }
    }
}

userland::program!();
