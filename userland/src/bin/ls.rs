//! `ls`: list the entries of a directory.
//!
//! Usage: `ls [-l] [path...]`. Without `-l` the names are written one by
//! one, a directory first with a trailing separator. With `-l` every entry
//! is written with its kind, size, owner and permissions.

#![no_std]
#![no_main]

use userland::commands::{EXIT_USAGE, parse_ls};
use userland::{PathText, eprintln, cwd, errno, normalize, print, println, stat};

fn user_main(arguments: &[&str]) -> i32 {
    let options = match parse_ls(arguments) {
        Ok(options) => options,
        Err(error) => {
            if error == userland::commands::CommandError::Usage {
                eprintln!("ls: usage: ls [-l] [path...]");
            } else {
                eprintln!("ls: {}", error.description());
            }
            return EXIT_USAGE;
        }
    };
    let paths: &[&str] = if options.paths.is_empty() { &[""] } else { options.paths.as_slice() };
    let mut status = 0;
    for argument in paths {
        let path = if argument.is_empty() {
            PathText::from(cwd())
        } else {
            match normalize(argument) {
                Ok(path) => path,
                Err(error) => {
                    eprintln!("ls: {}: {}", argument, errno::text(error));
                    status = 1;
                    continue;
                }
            }
        };
        if let Err(error) = list(path.as_str(), options.long) {
            eprintln!("ls: {}: {}", argument, errno::text(error));
            status = 1;
        }
    }
    status
}

fn list(path: &str, long: bool) -> Result<usize, u64> {
    let metadata = stat(path)?;
    if metadata.is_file() {
        println!("{}", path);
        return Ok(1);
    }
    let mut buffer = [0u8; 2048];
    let length = userland::getdents(path, &mut buffer)?;
    let mut offset = 0;
    let mut count = 0;
    while offset + 2 <= length {
        let kind = buffer[offset] as char;
        let name_length = buffer[offset + 1] as usize;
        if offset + 2 + name_length > length {
            break;
        }
        let name = core::str::from_utf8(&buffer[offset + 2..offset + 2 + name_length]).unwrap_or("?");
        count += 1;
        if long {
            let mut child = PathText::from(path);
            if !child.as_str().ends_with('/') {
                child.push("/");
            }
            child.push(name);
            describe(child.as_str(), name, kind);
        } else if kind == 'd' {
            println!("{}/", name);
        } else {
            println!("{}", name);
        }
        offset += 2 + name_length;
    }
    Ok(count)
}

fn describe(path: &str, name: &str, kind: char) {
    let kind = if kind == 'd' { "dir " } else { "file" };
    match stat(path) {
        Ok(metadata) => {
            let mode = metadata.permissions;
            print!("{} {:>8} ", kind, metadata.size);
            if metadata.owner == 0 {
                print!("{:<6} ", "root");
            } else {
                print!("{:<6} ", metadata.owner - 1);
            }
            println!(
                "{}{}{} {}{}",
                if mode & 1 != 0 { 'r' } else { '-' },
                if mode & 2 != 0 { 'w' } else { '-' },
                if mode & 4 != 0 { 'x' } else { '-' },
                name,
                if kind == "dir " { "/" } else { "" }
            );
        }
        Err(error) => println!("{} ?: {}", name, errno::text(error)),
    }
}

userland::program!();
