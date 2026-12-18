//! `cp`: copy a file.
//!
//! Usage: `cp source destination`.

#![no_std]
#![no_main]

use userland::commands::{EXIT_USAGE, expect_count};
use userland::{eprintln, errno, flags, normalize, stat};

fn user_main(arguments: &[&str]) -> i32 {
    if expect_count(arguments, 2).is_err() {
        eprintln!("cp: usage: cp source destination");
        return EXIT_USAGE;
    }
    let result = (|| -> Result<(), u64> {
        let source = normalize(arguments[0])?;
        let mut destination = normalize(arguments[1])?;
        match stat(destination.as_str()) {
            Ok(metadata) if metadata.is_directory() => {
                let name = userland::base_name(source.as_str());
                if !destination.as_str().ends_with('/') {
                    destination.push("/");
                }
                destination.push(name);
            }
            Ok(_) | Err(errno::NOT_FOUND) => {}
            Err(error) => return Err(error),
        }
        let from = userland::open(source.as_str(), flags::READ)?;
        let to = match userland::open(
            destination.as_str(),
            flags::WRITE | flags::CREATE | flags::TRUNCATE,
        ) {
            Ok(fd) => fd,
            Err(error) => {
                let _ = userland::close(from);
                return Err(error);
            }
        };
        let copied = userland::copy_between(from, to);
        let _ = userland::close(from);
        let _ = userland::close(to);
        copied.map(|_| ())
    })();
    match result {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("cp: {}: {}", arguments[1], errno::text(error));
            1
        }
    }
}

userland::program!();
