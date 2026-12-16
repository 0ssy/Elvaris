//! Integration test: the userland of Elvaris in QEMU.
//!
//! The test boots the kernel, waits for the shell of the userland, and
//! drives the shell the way a person at the keyboard would. It asserts:
//!
//! - the kernel mounts the filesystem and starts `/init`,
//! - the shell starts, shows its prompt, and answers the built-in commands,
//! - the shell finds a program of the filesystem and runs it,
//! - the shell reports the exit status of that program,
//! - the shell reports the commands it does not know,
//! - the machine stops when the shell is told to stop, and QEMU reports the
//!   exit code of the guest.

mod common;

use common::{assert_boot_success, find_uefi_image, run_qemu_session};

/// The commands the test sends to the shell.
const COMMANDS: &[&str] = &[
    "help",
    "pwd",
    "ls",
    "ls /bin",
    "echo hello world",
    "ps",
    "mem",
    "cat /nope",
    "nosuchcommand",
    "hello",
    "clear",
    "exit",
];

/// Markers the machine must show for a working userland, in this order.
const REQUIRED_MARKERS: &[&str] = &[
    // The filesystem and the first program of the machine.
    "Elvaris kernel: storage: the filesystem is mounted",
    "Elvaris kernel: user: starting the userland: program=/init",
    // The shell of the userland.
    "Elvaris shell. Type help for the commands.",
    // The built-in commands.
    "commands: help pwd cd echo mem sync clear true false exit shutdown reboot",
    "programs: ls cat mkdir rm touch cp mv chmod chown ps kill dmesg mount umount mkfs runas",
    // The programs of the filesystem, started by the shell.
    " PID PPID    UID STATE     NAME",
    "running   /bin/ps",
    "memory: ",
    // The commands that do not work.
    "cat: /nope: no such file or directory",
    "sh: nosuchcommand: command not found",
    "Hello from the Elvaris userland!",
    "exit status: 0",
    // The end of the userland.
    "Elvaris kernel: user: the userland ended",
];

/// Markers that must not appear: a fault of the userland is not a fault of
/// the kernel.
const FORBIDDEN_MARKERS: &[&str] = &[
    "Elvaris kernel: EXCEPTION",
    "Elvaris kernel: PANIC",
    "Elvaris kernel: user: the userland could not run",
    "Elvaris kernel: user: invalid pointer",
];

#[test]
fn the_shell_runs_the_commands_of_the_user() {
    let image =
        find_uefi_image().expect("uefi.img not found under target/ — build the `os` package first");

    let output = run_qemu_session(image.as_path(), COMMANDS).expect("failed to launch QEMU");

    assert_boot_success(&output, REQUIRED_MARKERS);
    let mut position = 0usize;
    for marker in REQUIRED_MARKERS {
        let found = output.stdout[position..]
            .find(marker)
            .unwrap_or_else(|| panic!("missing marker {:?} after offset {}; {}", marker, position, output.describe()));
        position += found + marker.len();
    }

    for marker in FORBIDDEN_MARKERS {
        assert!(
            !output.stdout.contains(marker),
            "the serial output must not contain {:?}; {}",
            marker,
            output.describe()
        );
    }
}

#[test]
fn the_shell_answers_the_built_in_commands() {
    let image =
        find_uefi_image().expect("uefi.img not found under target/ — build the `os` package first");

    let output = run_qemu_session(image.as_path(), COMMANDS).expect("failed to launch QEMU");

    // The answer of `pwd` is the root of the filesystem.
    assert!(
        output.stdout.contains("sh> pwd/"),
        "the shell did not answer pwd with the root; {}",
        output.describe()
    );

    // The answer of `echo` is the text of its argument.
    assert!(
        output.stdout.contains("sh> echo hello worldhello world"),
        "the shell did not answer echo with its argument; {}",
        output.describe()
    );

    // The answer of `ls` holds the entries of the root, the answer of
    // `ls /bin` holds the programs of the filesystem.
    assert!(
        output.stdout.contains("bin/\r\ndev/\r\netc/\r\ninit\r\ntmp/"),
        "the listing of the root does not hold the init program; {}",
        output.describe()
    );
    assert!(
        output.stdout.contains("false\r\nhello\r\nkill\r\nls\r\nmkdir"),
        "the listing of /bin does not hold the hello program; {}",
        output.describe()
    );
}

#[test]
fn the_shell_reports_the_exit_status_of_a_program() {
    let image =
        find_uefi_image().expect("uefi.img not found under target/ — build the `os` package first");

    let output = run_qemu_session(image.as_path(), &["hello"]).expect("failed to launch QEMU");

    let hello = output
        .stdout
        .find("Hello from the Elvaris userland!")
        .expect("the shell did not start the hello program");
    let status = output
        .stdout
        .find("exit status: 0")
        .expect("the shell did not report the exit status of the program");

    assert!(
        hello < status,
        "the status has to follow the output of the program; {}",
        output.describe()
    );
}
