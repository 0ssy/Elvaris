//! `chmod`: change the permissions of a file.
//!
//! Usage: `chmod mode path...`. The mode is octal: read (1), write (2) and
//! execute (4).

#![no_std]
#![no_main]

use userland::commands::{EXIT_USAGE, parse_mode};
use userland::{eprintln, errno, normalize};

fn user_main(arguments: &[&str]) -> i32 {
    if arguments.len() < 2 {
        eprintln!("chmod: usage: chmod mode path...");
        return EXIT_USAGE;
    }
    let mode = match parse_mode(arguments[0]) {
        Ok(mode) => mode,
        Err(error) => {
            eprintln!("chmod: {}: {}", arguments[0], error.description());
            return EXIT_USAGE;
        }
    };
    let mut status = 0;
    for argument in &arguments[1..] {
        let result = normalize(argument).and_then(|path| userland::chmod(path.as_str(), mode));
        if let Err(error) = result {
            eprintln!("chmod: {}: {}", argument, errno::text(error));
            status = 1;
        }
    }
    status
}

userland::program!();
