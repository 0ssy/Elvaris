//! `rm`: remove files and empty directories.
//!
//! Usage: `rm [-f] [-r] path...`. Without `-r` a directory is removed only
//! when it is empty; `-f` hides the message of a missing file.

#![no_std]
#![no_main]

use userland::{PathText, eprintln, errno, normalize, stat};

fn user_main(arguments: &[&str]) -> i32 {
    let mut force = false;
    let mut recursive = false;
    let mut names: [&str; 16] = [""; 16];
    let mut count = 0;
    for argument in arguments {
        match *argument {
            "-f" => force = true,
            "-r" | "-R" => recursive = true,
            other => {
                if count < names.len() {
                    names[count] = other;
                    count += 1;
                }
            }
        }
    }
    if count == 0 {
        eprintln!("rm: usage: rm path...");
        return 2;
    }
    let mut status = 0;
    for name in &names[..count] {
        if let Err(error) = remove(name, recursive, force) {
            eprintln!("rm: {}: {}", name, errno::text(error));
            status = 1;
        }
    }
    status
}

fn remove(name: &str, recursive: bool, force: bool) -> Result<(), u64> {
    let path = normalize(name)?;
    let path = path.as_str();
    let metadata = match stat(path) {
        Ok(metadata) => metadata,
        Err(error) if error == errno::NOT_FOUND && force => return Ok(()),
        Err(error) => return Err(error),
    };
    if metadata.is_file() {
        return userland::unlink(path);
    }
    if !recursive {
        return userland::rmdir(path);
    }
    // Remove the entries first. The buffer is reused for every entry.
    let mut buffer = [0u8; 2048];
    let length = userland::getdents(path, &mut buffer)?;
    let mut offset = 0;
    while offset + 2 <= length {
        let name_length = buffer[offset + 1] as usize;
        if offset + 2 + name_length > length {
            break;
        }
        let child = core::str::from_utf8(&buffer[offset + 2..offset + 2 + name_length]).unwrap_or("");
        let mut child_path = PathText::from(path);
        if !child_path.as_str().ends_with('/') {
            child_path.push("/");
        }
        child_path.push(child);
        remove(child_path.as_str(), true, false)?;
        offset += 2 + name_length;
    }
    userland::rmdir(path)
}

userland::program!();
