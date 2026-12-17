//! `false`: do nothing and fail.

#![no_std]
#![no_main]

fn user_main(_arguments: &[&str]) -> i32 {
    1
}

userland::program!();
