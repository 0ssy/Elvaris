//! `mv`: rename or move a file or a directory.
//!
//! Usage: `mv source destination`. When the destination is a directory,
//! the source is moved into it.

#![no_std]
#![no_main]

use userland::commands::{EXIT_USAGE, expect_count};
use userland::{PathText, eprintln, errno, normalize, stat};

fn user_main(arguments: &[&str]) -> i32 {
    if expect_count(arguments, 2).is_err() {
        eprintln!("mv: usage: mv source destination");
        return EXIT_USAGE;
    }
    let result = (|| -> Result<(), u64> {
        let source = normalize(arguments[0])?;
        let mut destination = normalize(arguments[1])?;
        if let Ok(metadata) = stat(destination.as_str()) {
            if metadata.is_directory() {
                let name = userland::base_name(source.as_str());
                destination = PathText::from(destination.as_str());
                if !destination.as_str().ends_with('/') {
                    destination.push("/");
                }
                destination.push(name);
            }
        }
        userland::rename(source.as_str(), destination.as_str())
    })();
    match result {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("mv: {}: {}", arguments[0], errno::text(error));
            1
        }
    }
}

userland::program!();
