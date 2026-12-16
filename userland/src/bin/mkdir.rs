//! `mkdir`: create directories.
//!
//! Usage: `mkdir [-p] directory...`. `-p` also creates the missing parents.

#![no_std]
#![no_main]

use userland::{PathText, eprintln, errno, normalize};

fn user_main(arguments: &[&str]) -> i32 {
    let mut parents = false;
    let mut names: [&str; 16] = [""; 16];
    let mut count = 0;
    for argument in arguments {
        if *argument == "-p" {
            parents = true;
        } else if count < names.len() {
            names[count] = argument;
            count += 1;
        }
    }
    if count == 0 {
        eprintln!("mkdir: usage: mkdir directory...");
        return 2;
    }
    let mut status = 0;
    for name in &names[..count] {
        if let Err(error) = make(name, parents) {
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
            let parent = userland::dir_name(path.as_str());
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
