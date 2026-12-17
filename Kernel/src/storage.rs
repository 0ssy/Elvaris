//! The storage of the kernel: the filesystem the user programs see.
//!
//! The kernel owns exactly one mounted filesystem. It is created when the
//! kernel starts, it holds the programs of the machine, and every system
//! call that touches a file goes through it.
//!
//! # The medium
//!
//! The kernel looks for a block device of the PCI bus that is not the disk
//! the machine boots from. If the device holds a valid filesystem, the
//! kernel mounts it at boot and the files survive a restart. If it is empty,
//! foreign or damaged, the kernel leaves it alone, says so on the serial
//! console, and keeps the files of the machine in memory. A program with
//! the right to do so can format the device with [`format_root`], or mount
//! an existing filesystem with [`mount_root`].
//!
//! # The lock
//!
//! The filesystem is behind a lock, because a system call may arrive while
//! the kernel is doing something else with the filesystem. The lock is not
//! recursive: a program that runs while the filesystem is locked would
//! deadlock, so the kernel always releases the lock before a program runs.
#![allow(dead_code)]

use alloc::boxed::Box;
use spin::Mutex;

use crate::block::{BLOCK_SIZE, BlockDevice};
use crate::fs::{FileSystem, FileType, FsError, Identity, MemFs, Medium, Permissions};
use crate::vmm::mapper::Mapper;

/// The filesystem of the machine.
static FILESYSTEM: Mutex<Option<MemFs>> = Mutex::new(None);

/// The data disk of the machine, when it is not mounted.
static DATA_DEVICE: Mutex<Option<Box<dyn BlockDevice>>> = Mutex::new(None);

/// The directories the filesystem of the machine holds.
pub const DIRECTORIES: [&str; 4] = ["/bin", "/dev", "/etc", "/tmp"];

/// The initial service policy consumed by `/init`.
///
/// The format is deliberately line-oriented and stable: `name program policy
/// max-restarts`. It is a data contract, not executable configuration.
pub const SERVICES_FILE: &str =
    "# Elvaris service policy v1\n\
shell /bin/sh on-failure 3\n";

/// The signature of a partition table at the start of a disk.
const PARTITION_TABLE: &[u8; 8] = b"EFI PART";

/// What the storage layer knows about the medium.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StorageReport {
    /// Whether the machine has a data disk.
    pub has_data_disk: bool,
    /// The medium of the mounted filesystem.
    pub medium: Medium,
    /// The number of times the filesystem was mounted.
    pub generation: u64,
    /// Whether the medium was dirty when it was mounted.
    pub recovered_from_dirty: bool,
    /// The number of unreferenced blocks found when the medium was mounted.
    pub lost_blocks: u64,
    /// The number of data blocks of the medium.
    pub data_blocks: u64,
    /// The number of data blocks the tree uses.
    pub used_blocks: u64,
    /// The number of inodes of the medium.
    pub inode_count: u32,
    /// The number of objects of the tree.
    pub inode_usage: u32,
    /// The device identifier, when the filesystem is on a disk.
    pub device: Option<[u8; 32]>,
}

/// Build the filesystem of the machine and mount it.
///
/// The function looks for a disk the machine can keep its files on. A disk
/// that already holds a filesystem of the kernel is mounted; any other disk
/// is left untouched. The directories of the system and the programs of the
/// initial userland are installed in a filesystem that is empty.
pub fn initialize(mapper: &mut Mapper) -> Result<(), FsError> {
    let disk = open_data_disk(mapper);
    let mut fs = match disk {
        Some(device) => {
            let mut candidate = MemFs::with_device(device);
            match candidate.mount() {
                Ok(()) => {
                    report_mount(&candidate);
                    if candidate.read_dir("/").map(|entries| entries.is_empty()).unwrap_or(false) {
                        install_system(&mut candidate)?;
                    } else if let Err(error) = harden_existing_system(&mut candidate) {
                        // Do not expose an old or partially hardened tree to
                        // user programs. Preserve the disk and use a fresh
                        // in-memory system rather than formatting it.
                        unsafe {
                            crate::serial::write_str(
                                "Elvaris kernel: storage: system permission repair failed: ",
                            );
                            crate::serial::write_str(error.description());
                            crate::serial::write_newline();
                        }
                        *DATA_DEVICE.lock() = Some(candidate.into_device());
                        return finish_in_memory();
                    }
                    *FILESYSTEM.lock() = Some(candidate);
                    unsafe {
                        crate::serial::write_str(
                            "Elvaris kernel: storage: the filesystem is on the disk\r\n",
                        );
                    }
                    return Ok(());
                }
                Err(FsError::NotFormatted) => {
                    // An empty medium (an all-zero superblock) holds no data
                    // of anyone: the system is installed on it. Any other
                    // medium is left untouched; `mkfs` formats it explicitly.
                    let device = candidate.into_device();
                    match MemFs::format(device, crate::cpu::timer::timer_ticks()) {
                        Ok(mut formatted) => {
                            // The new filesystem is mounted like any other:
                            // the programs are installed into it afterwards.
                            if let Err(error) = formatted.mount() {
                                unsafe {
                                    crate::serial::write_str(
                                        "Elvaris kernel: storage: the new filesystem could not be \
                                         mounted: ",
                                    );
                                    crate::serial::write_str(error.description());
                                    crate::serial::write_newline();
                                }
                                return finish_in_memory();
                            }
                            if let Err(error) = install_system(&mut formatted) {
                                unsafe {
                                    crate::serial::write_str(
                                        "Elvaris kernel: storage: the system could not be \
                                         installed: ",
                                    );
                                    crate::serial::write_str(error.description());
                                    crate::serial::write_newline();
                                }
                                return finish_in_memory();
                            }
                            report_mount(&formatted);
                            *FILESYSTEM.lock() = Some(formatted);
                            unsafe {
                                crate::serial::write_str(
                                    "Elvaris kernel: storage: the system was installed\r\n",
                                );
                                crate::serial::write_str(
                                    "Elvaris kernel: storage: the filesystem is on the disk\r\n",
                                );
                            }
                            return Ok(());
                        }
                        Err(error) => {
                            unsafe {
                                if error == FsError::IoError || error == FsError::ReadOnly {
                                    crate::serial::write_str(
                                        "Elvaris kernel: storage: the disk refused the writes, \
                                         files are in memory\r\n",
                                    );
                                } else {
                                    crate::serial::write_str(
                                        "Elvaris kernel: storage: the data disk could not be \
                                         formatted: ",
                                    );
                                    crate::serial::write_str(error.description());
                                    crate::serial::write_newline();
                                }
                            }
                            // The device is gone: the kernel keeps its files in
                            // memory and cannot format or mount it later.
                            return finish_in_memory();
                        }
                    }
                }
                Err(FsError::Unsupported) => {
                    unsafe {
                        crate::serial::write_str(
                            "Elvaris kernel: storage: the data disk holds an unknown filesystem; \
                             it is left untouched\r\n",
                        );
                    }
                }
                Err(FsError::Corrupt) => {
                    unsafe {
                        crate::serial::write_str(
                            "Elvaris kernel: storage: the data disk is damaged; \
                             it is left untouched (use the mkfs command to format it)\r\n",
                        );
                    }
                }
                Err(error) => {
                    unsafe {
                        crate::serial::write_str(
                            "Elvaris kernel: storage: the data disk could not be read: ",
                        );
                        crate::serial::write_str(error.description());
                        crate::serial::write_newline();
                    }
                }
            }
            // The device stays open: a format or a mount can use it later.
            *DATA_DEVICE.lock() = Some(candidate.into_device());
            MemFs::in_memory()
        }
        None => {
            unsafe {
                crate::serial::write_str(
                    "Elvaris kernel: storage: the machine has no data disk\r\n",
                );
            }
            MemFs::in_memory()
        }
    };
    fs.mount()?;
    install_system(&mut fs)?;
    *FILESYSTEM.lock() = Some(fs);
    unsafe {
        crate::serial::write_str("Elvaris kernel: storage: the filesystem is in memory\r\n");
    }
    Ok(())
}

/// Mount an in-memory filesystem with the initial system, and say so.
fn finish_in_memory() -> Result<(), FsError> {
    let mut fs = MemFs::in_memory();
    fs.mount()?;
    install_system(&mut fs)?;
    *FILESYSTEM.lock() = Some(fs);
    unsafe {
        crate::serial::write_str("Elvaris kernel: storage: the filesystem is in memory\r\n");
    }
    Ok(())
}

/// Print the report of a mount of a disk.
fn report_mount(fs: &MemFs) {
    if let Some(info) = fs.mount_info() {
        unsafe {
            crate::serial::write_str("Elvaris kernel: storage: mounted: generation=");
            crate::serial::write_fmt(core::format_args!("{}", info.generation));
            if info.recovered_from_dirty {
                crate::serial::write_str(" recovered_from_dirty=yes");
            }
            crate::serial::write_str(" lost_blocks=");
            crate::serial::write_fmt(core::format_args!("{}", info.lost_blocks));
            crate::serial::write_newline();
        }
    }
}

/// Create the initial directories and programs of the machine and write
/// them to the medium of the filesystem.
fn install_system(fs: &mut MemFs) -> Result<(), FsError> {
    for directory in DIRECTORIES {
        // `/tmp` is writable by every identity. System directories are
        // readable and traversable by users but writable only by root.
        let permissions = if directory == "/tmp" {
            Permissions::directory()
        } else {
            Permissions::system_directory()
        };
        fs.create_dir(directory, permissions)?;
    }
    crate::user::programs::install(fs)?;
    fs.create_file("/etc/services", Permissions::system_write())?;
    let handle = fs.open("/etc/services", crate::fs::OpenFlags::write())?;
    fs.write(handle, SERVICES_FILE.as_bytes())?;
    fs.close(handle)?;
    fs.sync()?;
    Ok(())
}

/// Repair system ownership and permissions on an existing filesystem without
/// replacing file contents or the installed service policy.
fn harden_existing_system(fs: &mut MemFs) -> Result<(), FsError> {
    fs.set_identity(Identity::system());
    for (path, permissions) in [
        ("/", Permissions::system_directory()),
        ("/bin", Permissions::system_directory()),
        ("/dev", Permissions::system_directory()),
        ("/etc", Permissions::system_directory()),
        ("/tmp", Permissions::directory()),
    ] {
        if fs.exists(path) {
            fs.set_owner(path, 0, 0)?;
            fs.set_permissions(path, permissions)?;
        }
    }

    if fs.exists("/bin") {
        for entry in fs.read_dir("/bin")? {
            if entry.file_type == FileType::File {
                let path = alloc::format!("/bin/{}", entry.name);
                fs.set_owner(&path, 0, 0)?;
                fs.set_permissions(&path, Permissions::program())?;
            }
        }
    }
    if fs.exists("/etc/services") {
        fs.set_owner("/etc/services", 0, 0)?;
        fs.set_permissions("/etc/services", Permissions::system_write())?;
    }
    fs.sync()
}

/// Run a function with the filesystem of the machine.
///
/// The function fails when the filesystem is not mounted. The lock is held
/// while the function runs, so the function must not start a program: the
/// program would ask for the filesystem again.
pub fn with_filesystem<R>(f: impl FnOnce(&mut MemFs) -> R) -> Result<R, FsError> {
    // The filesystem acts with the identity of the program that calls it,
    // so the permissions of the files are enforced.
    let identity = match crate::process::current_identity() {
        Some((uid, gid)) => crate::fs::Identity { uid, gid },
        None => crate::fs::Identity::system(),
    };
    let mut guard = FILESYSTEM.lock();
    let fs = guard.as_mut().ok_or(FsError::NotMounted)?;
    fs.set_identity(identity);
    Ok(f(fs))
}

/// Write the filesystem of the machine back into its device.
pub fn sync() -> Result<(), FsError> {
    match with_filesystem(|fs| fs.sync()) {
        Ok(result) => result,
        Err(_) => Err(FsError::NotMounted),
    }
}

/// Whether the filesystem of the machine is mounted.
pub fn is_mounted() -> bool {
    FILESYSTEM
        .lock()
        .as_ref()
        .map(|fs| fs.is_mounted())
        .unwrap_or(false)
}

/// The number of files the filesystem of the machine holds.
pub fn file_count() -> usize {
    match with_filesystem(|fs| fs.read_dir("/").map(|entries| entries.len()).unwrap_or(0)) {
        Ok(count) => count,
        Err(_) => 0,
    }
}

/// What the storage layer knows about the medium.
pub fn report() -> StorageReport {
    let guard = FILESYSTEM.lock();
    let has_data_disk = DATA_DEVICE.lock().is_some();
    let Some(fs) = guard.as_ref() else {
        return StorageReport {
            has_data_disk,
            medium: Medium::Memory,
            generation: 0,
            recovered_from_dirty: false,
            lost_blocks: 0,
            data_blocks: 0,
            used_blocks: 0,
            inode_count: 0,
            inode_usage: 0,
            device: None,
        };
    };
    let info = fs.mount_info();
    let mut device = None;
    if fs.medium() == Medium::Disk {
        let mut name = [0u8; 32];
        let id = fs.device().device_id().as_bytes();
        let length = id.len().min(name.len());
        name[..length].copy_from_slice(&id[..length]);
        device = Some(name);
    }
    StorageReport {
        has_data_disk,
        medium: fs.medium(),
        generation: info.map(|info| info.generation).unwrap_or(0),
        recovered_from_dirty: info.map(|info| info.recovered_from_dirty).unwrap_or(false),
        lost_blocks: info.map(|info| info.lost_blocks).unwrap_or(0),
        data_blocks: fs.data_block_limit().unwrap_or(0),
        used_blocks: fs.used_blocks(),
        inode_count: info.map(|info| info.inode_count).unwrap_or(0),
        inode_usage: fs.inode_usage(),
        device,
    }
}

/// Format the data disk and mount the root filesystem on it.
///
/// The old content of the disk is discarded. The function is the only place
/// where the kernel creates a filesystem, and it runs only when a program
/// asks for it. The files of the in-memory filesystem are lost.
pub fn format_root(now: u64) -> Result<(), FsError> {
    let device = DATA_DEVICE.lock().take().ok_or(FsError::NotFound)?;
    let mut formatted = match MemFs::format(device, now) {
        Ok(formatted) => formatted,
        Err(error) => return Err(error),
    };
    formatted.mount()?;
    install_system(&mut formatted)?;
    let mut guard = FILESYSTEM.lock();
    if let Some(old) = guard.as_ref() {
        if old.medium() == Medium::Disk {
            // The disk that was mounted is replaced by the formatted one.
        }
    }
    *guard = Some(formatted);
    Ok(())
}

/// Mount the data disk on the root filesystem.
///
/// The disk must hold a formatted filesystem. The files of the in-memory
/// filesystem are lost.
pub fn mount_root() -> Result<(), FsError> {
    let device = DATA_DEVICE.lock().take().ok_or(FsError::NotFound)?;
    let mut candidate = MemFs::with_device(device);
    match candidate.mount() {
        Ok(()) => {
            report_mount(&candidate);
            if candidate.read_dir("/").map(|entries| entries.is_empty()).unwrap_or(false) {
                install_system(&mut candidate)?;
            }
            *FILESYSTEM.lock() = Some(candidate);
            Ok(())
        }
        Err(error) => {
            *DATA_DEVICE.lock() = Some(candidate.into_device());
            Err(error)
        }
    }
}

/// Unmount the root filesystem.
///
/// The files are written back to the disk, which is marked clean, and the
/// kernel continues with an empty filesystem in memory. [`mount_root`]
/// brings the files of the disk back.
pub fn unmount_root() -> Result<(), FsError> {
    let mut fs = FILESYSTEM.lock().take().ok_or(FsError::NotMounted)?;
    if fs.medium() != Medium::Disk {
        *FILESYSTEM.lock() = Some(fs);
        return Err(FsError::Unsupported);
    }
    fs.unmount()?;
    let device = fs.into_device();
    let mut memory = MemFs::in_memory();
    memory.mount()?;
    install_system(&mut memory)?;
    *DATA_DEVICE.lock() = Some(device);
    *FILESYSTEM.lock() = Some(memory);
    Ok(())
}

/// The disk the machine can keep its files on.
///
/// The function looks for a block device of the PCI bus. The disk the
/// machine boots from holds the partition table of the machine, so it is
/// not a data disk, and it is skipped.
fn open_data_disk(mapper: &mut Mapper) -> Option<Box<dyn BlockDevice>> {
    let devices = crate::pci::find_block_devices();
    for (slot, device) in devices.into_iter().enumerate() {
        let block_device = match crate::block::virtio::VirtioBlockDevice::open(&device, mapper, slot) {
            Ok(device) => device,
            Err(error) => {
                unsafe {
                    crate::serial::write_str("Elvaris kernel: storage: the block device could not be opened: ");
                    crate::serial::write_fmt(core::format_args!("{:?}\r\n", error));
                }
                continue;
            }
        };
        if holds_partition_table(&block_device) {
            continue;
        }
        return Some(Box::new(block_device));
    }
    None
}

/// Whether a disk holds a partition table.
///
/// A disk that holds one is the disk the machine boots from.
fn holds_partition_table(device: &crate::block::virtio::VirtioBlockDevice) -> bool {
    let mut block = [0u8; BLOCK_SIZE];
    if device.read_block(1, &mut block).is_err() {
        // If we cannot identify the boot medium, do not risk mounting over it.
        return true;
    }
    &block[..PARTITION_TABLE.len()] == PARTITION_TABLE
}
