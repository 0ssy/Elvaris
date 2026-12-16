//! `runas`: run a program with the identity of another user.
//!
//! Usage: `runas uid program [arguments...]`. Only the owner of the machine
//! may do it. The program that runs gets the identity of the user; it
//! cannot get it back.

#![no_std]
#![no_main]

use userland::{PathText, eprintln, errno, parse_number};

fn user_main(arguments: &[&str]) -> i32 {
    if arguments.len() < 2 {
        eprintln!("runas: usage: runas uid program [arguments...]");
        return 2;
    }
    let uid = match parse_number(arguments[0]) {
        Some(uid) => uid,
        None => {
            eprintln!("runas: {}: not a user number", arguments[0]);
            return 2;
        }
    };
    if let Err(error) = userland::setuid(uid, uid) {
        eprintln!("runas: {}", errno::text(error));
        return 1;
    }
    let mut command = PathText::empty();
    command.push(arguments[1]);
    if !arguments[1].contains('/') {
        let mut path = PathText::from("/bin/");
        path.push(arguments[1]);
        command = path;
    }
    let mut text = PathText::empty();
    for (index, argument) in arguments[2..].iter().enumerate() {
        if index > 0 {
            text.push(" ");
        }
        text.push(argument);
    }
    match userland::run(command.as_str(), text.as_str()) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("runas: {}: {}", arguments[1], errno::text(error));
            1
        }
    }
}

userland::program!();
