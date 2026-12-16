//! `pwd`: write the current directory.

#![no_std]
#![no_main]

use userland::{cwd, println};

fn user_main(_arguments: &[&str]) -> i32 {
    println!("{}", cwd());
    0
}

userland::program!();
