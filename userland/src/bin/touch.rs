//! `touch`: create the files that do not exist. A file that exists is left
//! alone: the timestamps of a file are not changed by a program yet.

#![no_std]
#![no_main]

use userland::{eprintln, errno, flags, normalize};

fn user_main(arguments: &[&str]) -> i32 {
    if arguments.is_empty() {
        eprintln!("touch: usage: touch file...");
        return 2;
    }
    let mut status = 0;
    for argument in arguments {
        let result = (|| -> Result<(), u64> {
            let path = normalize(argument)?;
            let fd = userland::open(path.as_str(), flags::WRITE | flags::CREATE)?;
            userland::close(fd)
        })();
        if let Err(error) = result {
            eprintln!("touch: {}: {}", argument, errno::text(error));
            status = 1;
        }
    }
    status
}

userland::program!();
