//! Bounded persistence, reboot, and filesystem-soak integration tests.
//!
//! The soak workload has a fixed three-iteration limit. Each QEMU boot is
//! bounded by the shared 60-second harness timeout.

mod common;

use common::{create_data_disk, find_uefi_image, run_qemu_session_with_disk, TempDir, DATA_DISK_SIZE};
use std::time::Instant;

#[test]
fn bounded_soak_and_metadata_survive_a_reboot() {
    let image = find_uefi_image()
        .expect("uefi.img not found under target/ — build the `os` package first");
    let directory = TempDir::new("phase12-persistence-soak")
        .expect("create temporary test directory");
    let disk = directory.file("data.img");
    create_data_disk(&disk, DATA_DISK_SIZE).expect("create empty data disk");

    // Three fixed cycles exercise command launch/reap, file creation, write,
    // read, unlink, and sync. No unbounded loop is used.
    let first_started = Instant::now();
    let first = run_qemu_session_with_disk(
        image.as_path(),
        Some(disk.as_path()),
        &[
            "mkdir -p /tmp/phase12",
            "echo persisted-after-reboot > /tmp/phase12/kept",
            "chmod 0 /tmp/phase12/kept",
            "chown 1000:1000 /tmp/phase12/kept",
            "echo soak1 > /tmp/phase12/cycle1; cat /tmp/phase12/cycle1; rm /tmp/phase12/cycle1",
            "echo soak2 > /tmp/phase12/cycle2; cat /tmp/phase12/cycle2; rm /tmp/phase12/cycle2",
            "echo soak3 > /tmp/phase12/cycle3; cat /tmp/phase12/cycle3; rm /tmp/phase12/cycle3",
            "sync",
            "exit",
        ],
    )
    .expect("launch first bounded-soak boot");
    let first_elapsed = first_started.elapsed();
    eprintln!("phase12 measurement: first_boot_soak_and_sync_ms={}", first_elapsed.as_millis());
    for line in first
        .stdout
        .lines()
        .filter(|line| line.contains("resource: userland"))
    {
        eprintln!("phase12 resource: {line}");
    }
    assert!(first.is_success(), "first QEMU boot failed; {}", first.describe());
    assert!(
        first.stdout.contains("soak1") && first.stdout.contains("soak2") && first.stdout.contains("soak3"),
        "not all three bounded soak iterations ran; {}",
        first.describe()
    );
    assert!(
        first.stdout.contains("Elvaris kernel: storage: the filesystem is on the disk"),
        "the first boot did not use persistent storage; {}",
        first.describe()
    );

    // Reboot from the same medium. Verify data, owner and mode before
    // restoring read access and checking the file's content.
    let second_started = Instant::now();
    let second = run_qemu_session_with_disk(
        image.as_path(),
        Some(disk.as_path()),
        &[
            "ls -l /tmp/phase12",
            "cat /tmp/phase12/kept",
            "chown 0:0 /tmp/phase12/kept",
            "chmod 1 /tmp/phase12/kept",
            "cat /tmp/phase12/kept",
            "exit",
        ],
    )
    .expect("launch reboot persistence check");
    let second_elapsed = second_started.elapsed();
    eprintln!("phase12 measurement: remount_and_validation_ms={}", second_elapsed.as_millis());
    for line in second
        .stdout
        .lines()
        .filter(|line| line.contains("resource: userland"))
    {
        eprintln!("phase12 resource: {line}");
    }
    assert!(second.is_success(), "second QEMU boot failed; {}", second.describe());
    assert!(
        second.stdout.contains("Elvaris kernel: storage: mounted:"),
        "the reboot did not remount the filesystem; {}",
        second.describe()
    );
    assert!(second.stdout.contains("1000"), "the persisted owner is missing; {}", second.describe());
    assert!(second.stdout.contains("--- kept"), "the persisted mode 000 is missing; {}", second.describe());
    assert!(
        second.stdout.contains("permission denied"),
        "mode 000 did not deny the read after reboot; {}",
        second.describe()
    );
    assert!(
        second.stdout.contains("persisted-after-reboot"),
        "file content did not survive reboot; {}",
        second.describe()
    );
}
