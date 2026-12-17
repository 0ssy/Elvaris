//! `chown`: give a file to another user.
//!
//! Usage: `chown uid[:gid] path...`. Only the owner of the machine may do
//! it.

#![no_std]
#![no_main]

use userland::commands::{EXIT_USAGE, parse_owner};
use userland::{eprintln, errno, normalize};

fn user_main(arguments: &[&str]) -> i32 {
    if arguments.len() < 2 {
        eprintln!("chown: usage: chown uid[:gid] path...");
        return EXIT_USAGE;
    }
    let (uid, gid) = match parse_owner(arguments[0]) {
        Ok(owner) => owner,
        Err(error) => {
            eprintln!("chown: {}: {}", arguments[0], error.description());
            return EXIT_USAGE;
        }
    };
    let mut status = 0;
    for argument in &arguments[1..] {
        let result = normalize(argument).and_then(|path| userland::chown(path.as_str(), uid, gid));
        if let Err(error) = result {
            eprintln!("chown: {}: {}", argument, errno::text(error));
            status = 1;
        }
    }
    status
}

userland::program!();
