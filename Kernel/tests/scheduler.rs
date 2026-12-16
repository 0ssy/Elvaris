//! Process/address-space integration test in QEMU.

mod common;

use common::{assert_boot_success, find_uefi_image};

const SCHEDULER_MARKERS: &[&str] = &[
    "Elvaris kernel: process: private address spaces isolated; PMM baseline restored",
    "Elvaris kernel: process: parent blocked waiting for child: hello",
    "Elvaris kernel: process: child ready: hello",
    "Elvaris kernel: process: scheduled: hello",
    "Hello from the Elvaris userland!",
    "Elvaris kernel: process: child exited: hello status=0",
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

    assert_boot_success(&output, SCHEDULER_MARKERS);
    let mut previous = 0;
    for marker in &SCHEDULER_MARKERS[1..9] {
        let position = output
            .stdout
            .find(marker)
            .unwrap_or_else(|| panic!("missing ordered process marker {marker:?}"));
        assert!(
            position >= previous,
            "process marker {marker:?} appeared out of order:\n{}",
            output.stdout
        );
        previous = position;
    }
}

#[test]
fn qemu_timer_preempts_runnable_processes_and_sys_wait_blocks_for_active_child() {
    let image =
        find_uefi_image().expect("uefi.img not found under target/ — build the `os` package first");

    let output = common::run_qemu_session(image.as_path(), &["scheduler"])
        .expect("failed to launch QEMU");

    assert_boot_success(
        &output,
        &[
            "Elvaris kernel: process: spawned: /bin/scheduler-child pid=",
            "Elvaris kernel: process: timer preemption switched context",
            "scheduler: child running",
            "Elvaris kernel: process: parent blocked in SYS_WAIT",
            "Elvaris kernel: process: child exited: /bin/scheduler-child status=42",
            "Elvaris kernel: process: parent resumed after child",
            "scheduler: wait returned status=42",
            "scheduler: second wait rejected",
            "Elvaris kernel: process: resource baseline restored",
        ],
    );

    let marker_order = [
        "Elvaris kernel: process: spawned: /bin/scheduler-child pid=",
        "Elvaris kernel: process: timer preemption switched context",
        "scheduler: child running",
        "Elvaris kernel: process: parent blocked in SYS_WAIT",
        "Elvaris kernel: process: child exited: /bin/scheduler-child status=42",
        "Elvaris kernel: process: parent resumed after child",
        "scheduler: wait returned status=42",
        "scheduler: second wait rejected",
    ];
    let mut previous = 0;
    for marker in marker_order {
        let position = output
            .stdout
            .find(marker)
            .unwrap_or_else(|| panic!("missing ordered scheduler marker {marker:?}"));
        assert!(
            position >= previous,
            "scheduler marker {marker:?} appeared out of order:\n{}",
            output.stdout
        );
        previous = position;
    }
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
        "Elvaris kernel: process: parent blocked in SYS_WAIT",
        "Elvaris kernel: process: child faulted: /bin/scheduler-fault-child vector=6",
        "Elvaris kernel: process: parent resumed after child",
        "scheduler: fault wait returned status=255",
        "scheduler: fault child reaped once",
        "Elvaris kernel: process: resource baseline restored",
    ];
    assert_boot_success(&output, &markers);
    assert!(
        !output.stdout.contains("scheduler: fault child resumed"),
        "faulting process resumed after its invalid instruction:\n{}",
        output.stdout
    );
    let position = |marker: &str| {
        output
            .stdout
            .find(marker)
            .unwrap_or_else(|| panic!("missing ordered scheduler marker {marker:?}"))
    };
    let spawned = position(markers[0]);
    let child_running = position(markers[1]);
    let parent_blocked = position(markers[2]);
    let child_faulted = position(markers[3]);
    let parent_resumed = position(markers[4]);
    let wait_returned = position(markers[5]);
    let reaped = position(markers[6]);
    let baseline_restored = position(markers[7]);

    assert!(
        spawned < child_running,
        "fault child ran before it was spawned:\n{}",
        output.stdout
    );
    assert!(
        spawned < parent_blocked,
        "parent blocked before the child was spawned:\n{}",
        output.stdout
    );
    assert!(
        child_running < child_faulted && parent_blocked < child_faulted,
        "fault completion did not follow both child execution and parent wait:\n{}",
        output.stdout
    );
    assert!(
        child_faulted < parent_resumed
            && parent_resumed < wait_returned
            && wait_returned < reaped
            && reaped < baseline_restored,
        "fault-child completion markers appeared out of order:\n{}",
        output.stdout
    );
}
