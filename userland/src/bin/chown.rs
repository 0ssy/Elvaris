//! `chown`: give a file to another user.
//!
//! Usage: `chown uid[:gid] path...`. Only the owner of the machine may do
//! it.

#![no_std]
#![no_main]

use userland::{eprintln, errno, normalize, parse_number};

fn user_main(arguments: &[&str]) -> i32 {
    if arguments.len() < 2 {
        eprintln!("chown: usage: chown uid[:gid] path...");
        return 2;
    }
    let (uid, gid) = match arguments[0].split_once(':') {
        Some((uid, gid)) => match (parse_number(uid), parse_number(gid)) {
            (Some(uid), Some(gid)) => (uid, gid),
            _ => (0, 0),
        },
        None => match parse_number(arguments[0]) {
            Some(uid) => (uid, 0),
            None => (u64::MAX, u64::MAX),
        },
    };
    if uid == u64::MAX {
        eprintln!("chown: {}: the owner is not a number", arguments[0]);
        return 2;
    }
    let mut status = 0;
    for argument in arguments {
        let result = normalize(argument)
            .and_then(|path| userland::chown(path.as_str(), uid, gid));
        if let Err(error) = result {
            eprintln!("chown: {}: {}", argument, errno::text(error));
            status = 1;
        }
    }
    status
}

userland::program!();
