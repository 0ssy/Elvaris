//! `chmod`: change the permissions of a file.
//!
//! Usage: `chmod mode path...`. The mode is octal: read (1), write (2) and
//! execute (4).

#![no_std]
#![no_main]

use userland::{eprintln, errno, normalize, parse_octal};

fn user_main(arguments: &[&str]) -> i32 {
    if arguments.len() < 2 {
        eprintln!("chmod: usage: chmod mode path...");
        return 2;
    }
    let mode = match parse_octal(arguments[0]) {
        Some(mode) if mode <= 7 => mode,
        _ => {
            eprintln!("chmod: {}: the mode is not a number from 0 to 7", arguments[0]);
            return 2;
        }
    };
    let mut status = 0;
    for argument in arguments {
        let result = normalize(argument)
            .and_then(|path| userland::chmod(path.as_str(), mode));
        if let Err(error) = result {
            eprintln!("chmod: {}: {}", argument, errno::text(error));
            status = 1;
        }
    }
    status
}

userland::program!();
