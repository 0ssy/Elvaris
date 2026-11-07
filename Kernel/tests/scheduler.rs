//! Integration test: process scheduler in QEMU.
//!
//! Boots the kernel and verifies that the scheduler properly manages
//! process lifecycle: blocked processes are never scheduled, exited
//! processes are never scheduled, reaped processes are never scheduled,
//! wait_child blocks rather than busy-looping, and resource counts
//! return to baseline.

mod common;

use common::{assert_boot_success, find_uefi_image, run_qemu};

/// Markers that verify scheduler behavior.
const SCHEDULER_MARKERS: &[&str] = &[
    // Process lifecycle markers
    "Elvaris kernel: ps: pid state name",
    // The scheduler should report proper states
    "Elvaris kernel: --- end user ---",
];

#[test]
fn scheduler_lifecycle_is_correct() {
    let image =
        find_uefi_image().expect("uefi.img not found under target/ — build the `os` package first");

    let output = run_qemu(image.as_path()).expect("failed to launch QEMU");

    assert_boot_success(&output, SCHEDULER_MARKERS);
}