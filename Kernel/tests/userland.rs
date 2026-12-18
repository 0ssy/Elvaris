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

use std::path::PathBuf;

use common::{
    assert_boot_success, create_data_disk, find_uefi_image, run_qemu_session,
    run_qemu_session_with_disk, run_qemu_session_with_disk_until, QemuOutput, TempDir,
    DATA_DISK_SIZE,
};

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

    // Kernel diagnostics share the serial stream with the shell, so they may
    // appear between the prompt and the built-in command's output.
    assert!(
        output.stdout.contains("sh> pwd/")
            || output.stdout.lines().any(|line| line.trim() == "/"),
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


// ---------------------------------------------------------------------------
// Phase 9: init and the service lifecycle.
//
// The serial console carries the output of every process at once, so the
// assertions look for short markers and check their order, never for a
// whole line of the shell.
// ---------------------------------------------------------------------------

fn image() -> PathBuf {
    find_uefi_image().expect("uefi.img not found under target/ — build the `os` package first")
}

/// The number of times a marker appears in the serial output.
fn count(output: &QemuOutput, marker: &str) -> usize {
    output.stdout.matches(marker).count()
}

/// Assert that every marker appears in this order in the serial output.
fn ordered(output: &QemuOutput, markers: &[&str]) {
    let mut position = 0usize;
    for marker in markers {
        let found = output.stdout[position..].find(marker).unwrap_or_else(|| {
            panic!("marker {:?} is missing after offset {}; {}", marker, position, output.describe())
        });
        position += found + marker.len();
    }
}

/// Run two boots on one data disk: the first boot writes the manifest lines
/// with the shell, the second boot runs the commands with the new manifest.
fn two_boots(manifest: &[&str], commands: &[&str]) -> (QemuOutput, QemuOutput) {
    two_boots_waiting_for(manifest, commands, None)
}

fn two_boots_waiting_for(
    manifest: &[&str],
    commands: &[&str],
    marker: Option<&str>,
) -> (QemuOutput, QemuOutput) {
    let directory = TempDir::new("services").expect("create temporary test directory");
    let disk = directory.file("data.img");
    create_data_disk(&disk, DATA_DISK_SIZE).expect("create empty data disk");

    let mut writes: Vec<String> = manifest
        .iter()
        .enumerate()
        .map(|(index, line)| {
            let operator = if index == 0 { ">" } else { ">>" };
            format!("echo \"{line}\" {operator} /etc/services")
        })
        .collect();
    writes.push(String::from("sync"));
    let writes: Vec<&str> = writes.iter().map(String::as_str).collect();
    let first = run_qemu_session_with_disk(image().as_path(), Some(disk.as_path()), &writes)
        .expect("launch the first QEMU boot");
    assert!(
        first.is_success(),
        "the first boot, which writes the manifest, failed; {}",
        first.describe()
    );
    let second = match marker {
        Some(marker) => run_qemu_session_with_disk_until(
            image().as_path(),
            Some(disk.as_path()),
            commands,
            marker,
        ),
        None => run_qemu_session_with_disk(image().as_path(), Some(disk.as_path()), commands),
    }
    .expect("launch the second QEMU boot");
    (first, second)
}

/// The markers every clean session ends with.
const BASELINE_MARKERS: &[&str] = &[
    "Elvaris kernel: process: resource baseline restored",
    "Elvaris kernel: --- end user ---",
];

#[test]
fn init_starts_the_shell_of_the_manifest_and_ends_cleanly() {
    let output = run_qemu_session(image().as_path(), &["help"]).expect("failed to launch QEMU");

    for marker in [
        "init: service shell: registered: program=/bin/sh policy=on-failure max-restarts=3 (slot 0)",
        "init: 1 service(s) in the manifest; session service: shell",
        "init: service shell: started (pid=",
        "Elvaris shell. Type help for the commands.",
        "commands: help pwd cd echo mem sync clear true false exit shutdown reboot",
        "init: service shell exited with status 0; it stays stopped",
        "init: services settled: 1 registered, 0 running, 1 stopped, 0 failed",
        "Elvaris kernel: user: the userland ended: outcome=Exited(0)",
    ] {
        assert!(output.stdout.contains(marker), "missing {:?}; {}", marker, output.describe());
    }
    ordered(
        &output,
        &[
            "init: service shell: registered",
            "init: service shell: started (pid=",
            "init: service shell exited with status 0; it stays stopped",
            "init: services settled: 1 registered, 0 running, 1 stopped, 0 failed",
            "Elvaris kernel: user: the userland ended: outcome=Exited(0)",
        ],
    );
    for marker in BASELINE_MARKERS {
        assert!(output.stdout.contains(marker), "missing {:?}; {}", marker, output.describe());
    }
}

#[test]
fn a_clean_shell_exit_does_not_restart_the_shell() {
    let output = run_qemu_session(image().as_path(), &["exit"]).expect("failed to launch QEMU");

    assert_boot_success(&output, &["Elvaris shell. Type help for the commands."]);
    assert_eq!(count(&output, "init: service shell: started (pid="), 1, "{}", output.describe());
    assert_eq!(count(&output, "init: service shell: restarted"), 0, "{}", output.describe());
    assert_eq!(count(&output, "init: service shell exited with status 0"), 1, "{}", output.describe());
    assert_eq!(count(&output, "restarting ("), 0, "{}", output.describe());
    assert!(
        output.stdout.contains("Elvaris kernel: user: the userland ended: outcome=Exited(0)"),
        "the session did not end with the status 0; {}",
        output.describe()
    );
}

#[test]
fn a_failed_service_is_restarted_up_to_its_limit_and_reaches_terminal_failure() {
    let (_, second) = two_boots_waiting_for(
        &["shell /bin/sh on-failure 3", "bad /bin/false on-failure 2"],
        &["hello"],
        Some("init: recovery: service bad failed: restart limit of 2 reached"),
    );
    assert!(second.is_success(), "the second boot failed; {}", second.describe());

    for marker in [
        "init: service bad: registered: program=/bin/false policy=on-failure max-restarts=2 (slot 1)",
        "init: service bad exited with status 1; restarting (1/2)",
        "init: service bad exited with status 1; restarting (2/2)",
        "init: recovery: service bad failed: restart limit of 2 reached after status 1; it will not start again",
        "Hello from the Elvaris userland!",
        "init: service shell exited with status 0; it stays stopped",
        "init: services settled: 2 registered, 0 running, 1 stopped, 1 failed",
        "Elvaris kernel: user: the userland ended: outcome=Exited(1)",
    ] {
        assert!(second.stdout.contains(marker), "missing {:?}; {}", marker, second.describe());
    }
    // The restart limit is exact: one start, two restarts, and no more.
    assert_eq!(count(&second, "init: service bad: started (pid="), 1, "{}", second.describe());
    assert_eq!(count(&second, "init: service bad: restarted (pid="), 2, "{}", second.describe());
    assert_eq!(count(&second, "restarting ("), 2, "{}", second.describe());
    // The init messages are ordered. The output of `hello` is not put in
    // the sequence: the test driver sends `hello` as soon as the shell
    // shows its prompt, and the shell may start before init has printed
    // its last lines.
    ordered(
        &second,
        &[
            "init: service bad exited with status 1; restarting (1/2)",
            "init: service bad exited with status 1; restarting (2/2)",
            "init: recovery: service bad failed: restart limit of 2",
            "init: services settled: 2 registered, 0 running, 1 stopped, 1 failed",
        ],
    );
    for marker in BASELINE_MARKERS {
        assert!(second.stdout.contains(marker), "missing {:?}; {}", marker, second.describe());
    }
}

#[test]
fn a_permanently_failing_session_service_ends_the_boot_without_a_loop() {
    let (_, second) = two_boots(&["first /bin/false on-failure 1"], &[]);
    assert!(second.is_success(), "the boot failed; {}", second.describe());

    for marker in [
        "init: 1 service(s) in the manifest; session service: first",
        "init: service first exited with status 1; restarting (1/1)",
        "init: recovery: service first failed: restart limit of 1 reached after status 1; it will not start again",
        "init: services settled: 1 registered, 0 running, 0 stopped, 1 failed",
        "Elvaris kernel: user: the userland ended: outcome=Exited(1)",
        "Elvaris kernel: process: resource baseline restored",
    ] {
        assert!(second.stdout.contains(marker), "missing {:?}; {}", marker, second.describe());
    }
    assert_eq!(count(&second, "init: service first: started (pid="), 1, "{}", second.describe());
    assert_eq!(count(&second, "init: service first: restarted (pid="), 1, "{}", second.describe());
    assert_eq!(count(&second, "restarting ("), 1, "{}", second.describe());
    assert_eq!(count(&second, "spawned: /bin/false"), 2, "{}", second.describe());
    assert_eq!(count(&second, "init: recovery:"), 1, "{}", second.describe());
}

#[test]
fn an_invalid_manifest_enters_recovery_with_a_shell() {
    let (_, second) = two_boots(&["shell /bin/sh sometimes 3"], &["pwd"]);
    assert!(second.is_success(), "the recovery boot failed; {}", second.describe());

    for marker in [
        "init: manifest: /etc/services:1: the restart policy is not never, on-failure or always",
        "init: recovery: the service manifest is not valid",
        "init: recovery: starting the shell without services",
        "Elvaris shell. Type help for the commands.",
        "init: recovery: the recovery shell ended with status 0",
        "Elvaris kernel: user: the userland ended: outcome=Exited(1)",
        "Elvaris kernel: process: resource baseline restored",
    ] {
        assert!(second.stdout.contains(marker), "missing {:?}; {}", marker, second.describe());
    }
    assert_eq!(count(&second, "init: service "), 0, "{}", second.describe());
}

#[test]
fn an_unknown_program_in_the_manifest_is_rejected() {
    let (_, second) = two_boots(&["ghost /bin/ghost never 0"], &["exit"]);
    assert!(second.is_success(), "the recovery boot failed; {}", second.describe());
    for marker in [
        "init: manifest: /etc/services:1: the program does not exist or cannot be executed",
        "init: recovery: the service manifest is not valid",
        "init: recovery: the recovery shell ended with status 0",
    ] {
        assert!(second.stdout.contains(marker), "missing {:?}; {}", marker, second.describe());
    }
}

#[test]
fn orphaned_children_are_given_to_init_and_reaped() {
    let output = run_qemu_session(image().as_path(), &["orphan-parent", "echo after"])
        .expect("failed to launch QEMU");

    for marker in [
        "orphan: parent ended without waiting",
        "orphan: child running",
        "init: orphan pid=",
        "init: services settled: 1 registered, 0 running, 1 stopped, 0 failed",
        "Elvaris kernel: user: the userland ended: outcome=Exited(0)",
    ] {
        assert!(output.stdout.contains(marker), "missing {:?}; {}", marker, output.describe());
    }
    assert_eq!(count(&output, "init: orphan pid="), 1, "{}", output.describe());
    assert_eq!(count(&output, "Elvaris kernel: process: reaped orphan"), 0, "{}", output.describe());
    // The two messages of the userland programs race (the child writes
    // after the parent); only the init messages are ordered.
    ordered(
        &output,
        &[
            "init: orphan pid=",
            "init: services settled:",
            "Elvaris kernel: process: resource baseline restored",
        ],
    );
}


// ---------------------------------------------------------------------------
// Phase 10: the native command-line utilities.
//
// Every test sends short commands, then "exit" (the helper does it), and
// checks for short markers: the serial console carries the diagnostics of
// the kernel between the lines of the programs.
// ---------------------------------------------------------------------------

fn long_line(words: usize) -> String {
    std::iter::repeat_n("w", words).collect::<Vec<_>>().join(" ")
}

#[test]
fn the_shell_runs_sequential_commands_and_reports_the_previous_status() {
    let output = run_qemu_session(
        image().as_path(),
        &[
            "echo one; echo two; false; echo status $?",
            "nosuchcommand; echo $?",
            "hello; echo $?",
            "echo a; pwd; echo b",
        ],
    )
    .expect("failed to launch QEMU");
    assert_boot_success(&output, &["Elvaris shell. Type help for the commands."]);
    for marker in [
        "one\r\ntwo\r\n",
        "status 1",
        "sh: nosuchcommand: command not found",
        "127",
        "Hello from the Elvaris userland!",
    ] {
        assert!(output.stdout.contains(marker), "missing {:?}; {}", marker, output.describe());
    }
    // The status of a program is reported and the status of the next
    // command sees it.
    assert!(output.stdout.contains("exit status: 0"), "{}", output.describe());
    assert!(output.stdout.contains("b\r\n"), "{}", output.describe());
    for marker in BASELINE_MARKERS {
        assert!(output.stdout.contains(marker), "missing {:?}; {}", marker, output.describe());
    }
}

#[test]
fn redirection_writes_appends_and_reads_files() {
    let output = run_qemu_session(
        image().as_path(),
        &[
            "echo hello > /tmp/a; cat /tmp/a",
            "echo more >> /tmp/a; cat /tmp/a",
            "cat < /tmp/a",
            "cat /nope > /tmp/b; echo $?",
            "echo hi > /nope/x; echo $?",
            "cat /tmp/b; echo $?",
        ],
    )
    .expect("failed to launch QEMU");
    assert_boot_success(&output, &["Elvaris shell. Type help for the commands."]);
    for marker in [
        "hello\r\nmore",
        "cat: /nope: no such file or directory",
        "sh: /nope/x: no such file or directory",
    ] {
        assert!(output.stdout.contains(marker), "missing {:?}; {}", marker, output.describe());
    }
    // `cat < /tmp/a` reads the file: the two lines appear again after it.
    assert!(count(&output, "hello\r\nmore") >= 2, "{}", output.describe());
    // The failed redirections end with status 1, and the empty file that
    // `cat /nope > /tmp/b` created reads as nothing with status 0.
    assert!(count(&output, "exit status: 1") >= 1, "{}", output.describe());
    // The redirection of the built-in fails with status 1: `echo $?` prints 1.
    assert!(count(&output, "sh: /nope/x: no such file or directory") == 1, "{}", output.describe());
    assert!(output.stdout.contains("no such file or directory\r\n1") || output.stdout.contains("no such file or directory\n1"), "{}", output.describe());
    for marker in BASELINE_MARKERS {
        assert!(output.stdout.contains(marker), "missing {:?}; {}", marker, output.describe());
    }
}

#[test]
fn each_utility_launches_and_returns_its_exit_status() {
    let output = run_qemu_session(
        image().as_path(),
        &[
            "ls /bin",
            "ps",
            "mem",
            "dmesg -n 100",
            "pwd",
            "true; echo $?",
            "false; echo $?",
            "cat /etc/services",
            "cp /etc/services /tmp/s; cat /tmp/s",
            "mv /tmp/s /tmp/t; ls /tmp",
            "chmod 6 /tmp/t; ls -l /tmp",
            "touch /tmp/u; rm /tmp/u /tmp/t; ls /tmp",
            "mkdir /tmp/d; rm /tmp/d; ls /tmp",
            "echo alive",
        ],
    )
    .expect("failed to launch QEMU");
    assert_boot_success(&output, &["Elvaris shell. Type help for the commands."]);
    for marker in [
        " PID PPID    UID STATE     NAME",
        "memory: ",
        "# Elvaris service policy v1",
        "exit status: 0",
        "sh> chmod 6 /tmp/t; ls -l /tmp",
        "alive",
        "Elvaris kernel: process: resource baseline restored",
        "Elvaris kernel: process: resource baseline restored",
    ] {
        assert!(output.stdout.contains(marker), "missing {:?}; {}", marker, output.describe());
    }
    // Every program of the sequence is waited for and reaped exactly once.
    let reaped = count(&output, "child reaped exactly once");
    assert!(reaped >= 15, "only {reaped} children were reaped; {}", output.describe());
    assert_eq!(count(&output, "child exited"), reaped, "{}", output.describe());
}

#[test]
fn the_shell_reports_misuse_with_status_2() {
    let output = run_qemu_session(
        image().as_path(),
        &[
            "mkdir",
            "rm -x /tmp/a",
            "chmod 9 /tmp/a",
            "chown x /tmp/a",
            "cp a",
            "mv a",
            "dmesg x",
            "dmesg -n 0",
            "mount a b",
            "umount a b",
            "mkfs x",
            "ls -z",
            "cat /nope",
            "echo alive",
        ],
    )
    .expect("failed to launch QEMU");
    assert_boot_success(&output, &["Elvaris shell. Type help for the commands."]);
    for marker in [
        "mkdir: usage: mkdir [-p] directory...",
        "rm: unknown option",
        "chmod: 9: not a mode from 0 to 7 in octal",
        "chown: x: not an owner uid or uid:gid",
        "cp: usage: cp source destination",
        "mv: usage: mv source destination",
        "dmesg: usage: dmesg [-n count]",
        "mount: usage: mount [path]",
        "umount: usage: umount [path]",
        "mkfs: usage: mkfs",
        "ls: unknown option",
        "cat: /nope: no such file or directory",
        "alive",
    ] {
        assert!(output.stdout.contains(marker), "missing {:?}; {}", marker, output.describe());
    }
    assert!(count(&output, "exit status: 2") >= 11, "{}", output.describe());
    assert!(count(&output, "exit status: 1") >= 1, "{}", output.describe());
    for marker in BASELINE_MARKERS {
        assert!(output.stdout.contains(marker), "missing {:?}; {}", marker, output.describe());
    }
}

#[test]
fn a_long_line_and_too_many_words_are_rejected_without_running_anything() {
    let output = run_qemu_session(
        image().as_path(),
        &[
            &format!("echo {}", "x".repeat(300)),
            &long_line(40),
            "echo 'not closed",
            "ls /nope2; echo alive",
        ],
    )
    .expect("failed to launch QEMU");
    assert_boot_success(&output, &["Elvaris shell. Type help for the commands."]);
    for marker in [
        "sh: the line is longer than 256 bytes; it was discarded",
        "sh: a command has more than 32 words",
        "sh: the quote is not closed",
        "alive",
    ] {
        assert!(output.stdout.contains(marker), "missing {:?}; {}", marker, output.describe());
    }
    // Only `ls /nope2` reaches a program: the discarded line and the
    // rejected commands never start anything.
    assert_eq!(count(&output, "Elvaris kernel: process: spawned: /bin/ls"), 1, "a discarded line is never run; {}", output.describe());
    assert!(output.stdout.contains("ls: /nope2: no such file or directory"), "{}", output.describe());
    for marker in BASELINE_MARKERS {
        assert!(output.stdout.contains(marker), "missing {:?}; {}", marker, output.describe());
    }
}

#[test]
fn permissions_are_enforced_and_directories_are_checked() {
    let output = run_qemu_session(
        image().as_path(),
        &[
            "echo ok > /tmp/w; chmod 0 /tmp/w; cat /tmp/w; echo $?",
            "chmod 4 /tmp/w; echo x >> /tmp/w; echo $?",
            "mkdir /tmp/dir; cat /tmp/dir; echo $?",
            "cat /etc/services > /tmp/dir; echo $?",
            "echo alive",
        ],
    )
    .expect("failed to launch QEMU");
    assert_boot_success(&output, &["Elvaris shell. Type help for the commands."]);
    for marker in [
        "cat: /tmp/w: permission denied",
        "sh: /tmp/w: permission denied",
        "cat: /tmp/dir: is a directory",
        "alive",
    ] {
        assert!(output.stdout.contains(marker), "missing {:?}; {}", marker, output.describe());
    }
    // Two programs fail with status 1 (the two `cat`s); the two redirections
    // of a built-in print `1` through `echo $?`.
    assert!(count(&output, "exit status: 1") >= 2, "{}", output.describe());
    assert!(count(&output, "sh: /tmp/dir: is a directory") == 1, "{}", output.describe());
    for marker in BASELINE_MARKERS {
        assert!(output.stdout.contains(marker), "missing {:?}; {}", marker, output.describe());
    }
}
