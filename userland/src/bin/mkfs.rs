//! `mkfs`: format the data disk and mount the root on it.
//!
//! The old files of the disk are lost. Only the owner of the machine may do
//! it.

#![no_std]
#![no_main]

use userland::commands::{EXIT_USAGE, expect_at_most};
use userland::{eprintln, errno, println};

fn user_main(arguments: &[&str]) -> i32 {
    if expect_at_most(arguments, 0).is_err() {
        eprintln!("mkfs: usage: mkfs");
        return EXIT_USAGE;
    }
    match userland::mkfs() {
        Ok(()) => {
            println!("mkfs: the data disk is formatted and mounted on /");
            0
        }
        Err(error) => {
            eprintln!("mkfs: {}", errno::text(error));
            1
        }
    }
}

userland::program!();
