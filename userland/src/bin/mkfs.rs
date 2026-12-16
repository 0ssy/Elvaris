//! `mkfs`: format the data disk and mount the root on it.
//!
//! The old files of the disk are lost. Only the owner of the machine may do
//! it.

#![no_std]
#![no_main]

use userland::{eprintln, errno, println};

fn user_main(_arguments: &[&str]) -> i32 {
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
