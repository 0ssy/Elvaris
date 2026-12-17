//! Process/address-space integration tests in QEMU.
//!
//! The shell of the userland starts the programs of the scheduler tests
//! (`/bin/hello`, `/bin/scheduler`, `/bin/scheduler-fault`). Every marker of
//! the kernel is searched in the serial output after the previous marker,
//! so that the order of the events is checked and the markers of the shell
//! itself (a second `parent blocked in SYS_WAIT`, for instance) do not
//! confuse the check.

mod common;

use common::{assert_boot_success, find_uefi_image};

/// The markers that must appear in this order in the serial output.
fn assert_ordered(output: &common::QemuOutput, markers: &[&str]) {
    let mut position = 0usize;
    for marker in markers {
        let found = output.stdout[position..]
            .find(marker)
            .unwrap_or_else(|| {
                panic!(
                    "serial output has no marker {:?} after offset {}; {}",
                    marker,
                    position,
                    output.describe()
                )
            });
        position += found + marker.len();
    }
}

const HELLO_MARKERS: &[&str] = &[
    "Elvaris kernel: process: private address spaces isolated; PMM baseline restored",
    "Elvaris kernel: user: starting the userland: program=/init",
    "Elvaris kernel: process: spawned: /bin/hello pid=",
    "Hello from the Elvaris userland!",
    "Elvaris kernel: user: exit: code=0",
    "Elvaris kernel: process: child exited: /bin/hello status=0",
    "Elvaris kernel: process: parent resumed after child",
    "Elvaris kernel: process: child reaped exactly once",
    "Elvaris kernel: process: resource baseline restored",
    "Elvaris kernel: ps: pid state name",
    "Elvaris kernel: --- end user ---",
];

#[test]
fn qemu_wait_child_blocks_parent_until_child_exits_and_reaps_once() {
    let image =
        find_uefi_image().expect("uefi.img not found under target/ — build the `os` package first");

    let output = common::run_qemu_session(image.as_path(), &["hello"])
        .expect("failed to launch QEMU");

    assert_boot_success(&output, HELLO_MARKERS);
    assert_ordered(&output, HELLO_MARKERS);
}

const SCHEDULER_MARKERS: &[&str] = &[
    "Elvaris kernel: process: timer preemption switched context",
    "Elvaris kernel: process: spawned: /bin/scheduler pid=",
    "Elvaris kernel: process: spawned: /bin/scheduler-child pid=",
    "scheduler: child running",
    "Elvaris kernel: user: exit: code=42",
    "Elvaris kernel: process: child exited: /bin/scheduler-child status=42",
    "Elvaris kernel: process: parent resumed after child",
    "Elvaris kernel: process: child reaped exactly once",
    "scheduler: wait returned status=42",
    "scheduler: second wait rejected",
    "Elvaris kernel: process: child exited: /bin/scheduler status=0",
    "Elvaris kernel: process: resource baseline restored",
];

#[test]
fn qemu_timer_preempts_runnable_processes_and_sys_wait_blocks_for_active_child() {
    let image =
        find_uefi_image().expect("uefi.img not found under target/ — build the `os` package first");

    let output = common::run_qemu_session(image.as_path(), &["scheduler"])
        .expect("failed to launch QEMU");

    assert_boot_success(&output, SCHEDULER_MARKERS);
    assert_ordered(&output, SCHEDULER_MARKERS);
}

#[test]
fn qemu_faulted_child_wakes_parent_without_resuming_faulting_context() {
    let image =
        find_uefi_image().expect("uefi.img not found under target/ — build the `os` package first");

    let output = common::run_qemu_session(image.as_path(), &["scheduler-fault"])
        .expect("failed to launch QEMU");

    let markers = [
        "Elvaris kernel: process: spawned: /bin/scheduler-fault-child pid=",
        "scheduler: fault child running",
        "Elvaris kernel: process: child faulted: /bin/scheduler-fault-child vector=6",
        "Elvaris kernel: process: parent resumed after child",
        "scheduler: fault wait returned status=255",
        "scheduler: fault child reaped once",
        "Elvaris kernel: process: resource baseline restored",
    ];
    assert_boot_success(&output, &markers);
    assert_ordered(&output, &markers);
    assert!(
        !output.stdout.contains("scheduler: fault child resumed"),
        "faulting process resumed after its invalid instruction:\n{}",
        output.stdout
    );
}
