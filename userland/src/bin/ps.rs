//! `ps`: list the processes of the machine.
//!
//! Every line is the identifier of the process, the identifier of its
//! parent, the identifier of its user, its state and its name. A process
//! sees its own processes and the processes of its user.

#![no_std]
#![no_main]

use userland::{eprintln, Process, errno, println};

fn user_main(_arguments: &[&str]) -> i32 {
    let mut list = [Process {
        pid: 0,
        ppid: 0,
        uid: 0,
        state: 0,
        name_len: 0,
        name: [0; 31],
    }; 16];
    match userland::proc_list(&mut list) {
        Ok(count) => {
            println!("{:>4} {:>4} {:>6} {:<9} NAME", "PID", "PPID", "UID", "STATE");
            for process in &list[..count] {
                println!(
                    "{:>4} {:>4} {:>6} {:<9} {}",
                    process.pid,
                    process.ppid,
                    process.uid,
                    process.state_name(),
                    process.name()
                );
            }
            0
        }
        Err(error) => {
            eprintln!("ps: {}", errno::text(error));
            1
        }
    }
}

userland::program!();
