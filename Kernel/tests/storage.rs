//! Integration tests for the persistent virtio block-device path.
//!
//! These tests attach a separate writable virtio disk to QEMU. The first
//! boot must install the filesystem on that disk; the second boot must mount
//! the same filesystem without reinstalling it.

mod common;

use common::{
    create_data_disk, find_uefi_image, run_qemu_session_with_disk, TempDir, DATA_DISK_SIZE,
};

const EXIT: &[&str] = &["exit"];

#[test]
fn a_data_disk_keeps_the_filesystem_across_reboots() {
    let image =
        find_uefi_image().expect("uefi.img not found under target/ — build the `os` package first");
    let directory = TempDir::new("persistent-storage").expect("create temporary test directory");
    let disk = directory.file("data.img");
    create_data_disk(&disk, DATA_DISK_SIZE).expect("create empty data disk");

    // The first boot installs the filesystem and writes a file into it.
    let first = run_qemu_session_with_disk(
        image.as_path(),
        Some(disk.as_path()),
        &["echo hello from the disk > /tmp/note", "sync", "cat /tmp/note", "exit"],
    )
    .expect("launch first QEMU boot with data disk");
    assert!(
        first.is_success(),
        "first QEMU boot failed; {}",
        first.describe()
    );
    assert!(
        first.stdout.contains("Elvaris kernel: storage: the system was installed"),
        "the first boot did not initialize the empty data disk; {}",
        first.describe()
    );
    assert!(
        first.stdout.contains("Elvaris kernel: storage: the filesystem is on the disk"),
        "the first boot did not mount the data disk; {}",
        first.describe()
    );
    assert!(
        first.stdout.contains("hello from the disk"),
        "the file could not be read back on the first boot; {}",
        first.describe()
    );

    // The second boot finds the filesystem and the file of the first boot.
    let second = run_qemu_session_with_disk(
        image.as_path(),
        Some(disk.as_path()),
        &["cat /tmp/note", "exit"],
    )
    .expect("launch second QEMU boot with the same data disk");
    assert!(
        second.is_success(),
        "second QEMU boot failed; {}",
        second.describe()
    );
    assert!(
        second.stdout.contains("Elvaris kernel: storage: mounted:"),
        "the second boot did not remount the persistent data disk; {}",
        second.describe()
    );
    assert!(
        second.stdout.contains("Elvaris kernel: storage: the filesystem is on the disk"),
        "the second boot did not use the disk; {}",
        second.describe()
    );
    assert!(
        !second.stdout.contains("Elvaris kernel: storage: the system was installed"),
        "the second boot reinitialized the disk instead of loading its filesystem; {}",
        second.describe()
    );
    assert!(
        second.stdout.contains("hello from the disk"),
        "the file of the first boot is missing after the reboot; {}",
        second.describe()
    );
}

#[test]
fn a_read_only_data_disk_does_not_stop_the_boot() {
    let image =
        find_uefi_image().expect("uefi.img not found under target/ — build the `os` package first");
    let directory = TempDir::new("read-only-storage").expect("create temporary test directory");
    let disk = directory.file("data.img");
    create_data_disk(&disk, DATA_DISK_SIZE).expect("create empty data disk");

    let output = common::run_qemu_session_with_read_only_disk(image.as_path(), disk.as_path(), EXIT)
        .expect("launch QEMU with a read-only data disk");
    assert!(output.is_success(), "QEMU boot failed; {}", output.describe());
    assert!(
        output
            .stdout
            .contains("Elvaris kernel: storage: the disk refused the writes, files are in memory"),
        "the boot did not report the read-only disk; {}",
        output.describe()
    );
    assert!(
        output.stdout.contains("Elvaris kernel: storage: the filesystem is in memory"),
        "the machine did not fall back to memory; {}",
        output.describe()
    );
    assert!(
        !output
            .stdout
            .contains("Elvaris kernel: storage: the filesystem is on the disk"),
        "the machine claimed to use a read-only disk; {}",
        output.describe()
    );
}

#[test]
fn an_unknown_disk_is_never_formatted_silently() {
    let image =
        find_uefi_image().expect("uefi.img not found under target/ — build the `os` package first");
    let directory = TempDir::new("unknown-storage").expect("create temporary test directory");
    let disk = directory.file("data.img");
    create_data_disk(&disk, DATA_DISK_SIZE).expect("create data disk");
    // A disk with data that is not a filesystem of the kernel.
    let contents: Vec<u8> = (0..DATA_DISK_SIZE).map(|index| (index % 251) as u8).collect();
    std::fs::write(&disk, &contents).expect("fill the disk with foreign data");

    let output = run_qemu_session_with_disk(image.as_path(), Some(disk.as_path()), EXIT)
        .expect("launch QEMU with an unknown data disk");
    assert!(output.is_success(), "QEMU boot failed; {}", output.describe());
    assert!(
        output
            .stdout
            .contains("Elvaris kernel: storage: the data disk holds an unknown filesystem; it is left untouched"),
        "the boot did not report the unknown disk; {}",
        output.describe()
    );
    let after = std::fs::read(&disk).expect("read the disk back");
    assert_eq!(after, contents, "the machine changed a disk it does not understand");
}
