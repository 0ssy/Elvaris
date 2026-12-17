//! `echo`: write the arguments, separated by spaces, and a newline.
//!
//! Usage: `echo [-n] [text...]`. `-n` leaves the newline out.

#![no_std]
#![no_main]

use userland::{Out, STDOUT, print};

fn user_main(arguments: &[&str]) -> i32 {
    let mut newline = true;
    let mut start = 0;
    if arguments.first() == Some(&"-n") {
        newline = false;
        start = 1;
    }
    use core::fmt::Write;
    let mut out = Out { fd: STDOUT };
    for (index, word) in arguments[start..].iter().enumerate() {
        if index > 0 {
            let _ = out.write_str(" ");
        }
        let _ = out.write_str(word);
    }
    if newline {
        let _ = out.write_str("\n");
    }
    let _ = print!("");
    0
}

userland::program!();
