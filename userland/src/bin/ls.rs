//! `ls`: list the entries of a directory.
//!
//! Usage: `ls [-l] [path...]`. Without `-l` the names are written one by
//! one, a directory first with a trailing separator. With `-l` every entry
//! is written with its kind, size, owner and permissions.

#![no_std]
#![no_main]

use userland::{PathText, eprintln, cwd, errno, normalize, print, println, stat};

fn user_main(arguments: &[&str]) -> i32 {
    let mut long = false;
    let mut paths = 0;
    for argument in arguments {
        if *argument == "-l" {
            long = true;
        } else if argument.starts_with('-') && argument.len() > 1 {
            eprintln!("ls: unknown option: {}", argument);
            return 2;
        } else {
            paths += 1;
        }
    }
    let mut status = 0;
    let targets: &[&str] = if paths == 0 { &[""] } else { arguments };
    let mut listed = 0;
    for argument in targets {
        if argument.starts_with('-') && argument.len() > 1 && paths > 0 {
            continue;
        }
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
        match list(path.as_str(), long) {
            Ok(count) => listed += count,
            Err(error) => {
                eprintln!("ls: {}: {}", argument, errno::text(error));
                status = 1;
            }
        }
    }
    let _ = listed;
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
