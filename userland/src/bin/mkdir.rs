//! `mkdir`: create directories.
//!
//! Usage: `mkdir [-p] directory...`. `-p` also creates the missing parents.

#![no_std]
#![no_main]

use userland::commands::{CommandError, EXIT_USAGE, parse_mkdir};
use userland::{PathText, eprintln, errno, normalize};

fn user_main(arguments: &[&str]) -> i32 {
    let options = match parse_mkdir(arguments) {
        Ok(options) => options,
        Err(error) => {
            if error == CommandError::Usage {
                eprintln!("mkdir: usage: mkdir [-p] directory...");
            } else {
                eprintln!("mkdir: {}", error.description());
            }
            return EXIT_USAGE;
        }
    };
    let mut status = 0;
    for name in options.names.as_slice() {
        if let Err(error) = make(name, options.parents) {
            eprintln!("mkdir: {}: {}", name, errno::text(error));
            status = 1;
        }
    }
    status
}

fn make(name: &str, parents: bool) -> Result<(), u64> {
    let path = normalize(name)?;
    match userland::mkdir(path.as_str(), 0x7) {
        Ok(()) => Ok(()),
        Err(error) if error == errno::NOT_FOUND && parents => {
            // Create the parents first, then the directory.
            let parent = userland::commands::parent_path(path.as_str());
            if parent != "/" && parent != "." {
                let mut parent = PathText::from(parent);
                let _ = &mut parent;
                make(parent.as_str(), true)?;
            }
            userland::mkdir(path.as_str(), 0x7)
        }
        Err(error) => Err(error),
    }
}

userland::program!();
