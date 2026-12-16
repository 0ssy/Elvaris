//! `true`: do nothing and succeed.

#![no_std]
#![no_main]

fn user_main(_arguments: &[&str]) -> i32 {
    0
}

userland::program!();
