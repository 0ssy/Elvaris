//! `cat`: write the content of the files to the standard output.
//!
//! Usage: `cat [file...]`. A file that cannot be read is reported on the
//! standard error and the other files are still read. Without a file the
//! standard input is copied to the standard output.

#![no_std]
#![no_main]

use userland::{STDOUT, eprintln, errno, fail, flags, normalize};

fn user_main(arguments: &[&str]) -> i32 {
    if arguments.is_empty() {
        // Without a file, the standard input is copied to the standard
        // output; with a redirection this reads the file.
        return match userland::copy_between(userland::STDIN, STDOUT) {
            Ok(_) => 0,
            Err(error) => fail!("cat", "the standard input", error),
        };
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
