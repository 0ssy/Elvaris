//! `cat`: write the content of the files to the standard output.
//!
//! Usage: `cat [file...]`. A file that cannot be read is reported on the
//! standard error and the other files are still read.

#![no_std]
#![no_main]

use userland::{eprintln, STDOUT, errno, flags, normalize};

fn user_main(arguments: &[&str]) -> i32 {
    if arguments.is_empty() {
        eprintln!("cat: usage: cat file...");
        return 2;
    }
    let mut status = 0;
    for argument in arguments {
        let result = (|| -> Result<(), u64> {
            let path = normalize(argument)?;
            let fd = userland::open(path.as_str(), flags::READ)?;
            let copied = userland::copy_between(fd, STDOUT);
            let _ = userland::close(fd);
            copied?;
            Ok(())
        })();
        if let Err(error) = result {
            eprintln!("cat: {}: {}", argument, errno::text(error));
            status = 1;
        }
    }
    status
}

userland::program!();
