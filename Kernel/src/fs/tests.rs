//! Unit tests for the filesystem interface, the path rules and the
//! in-memory filesystem.
//!
//! The tests run on the host. They never touch a device, a page table or the
//! console: the memory-backed block device stands in for the medium.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use super::memfs::MemFs;
use super::path::{MAX_NAME_LENGTH, MAX_PATH_LENGTH, Path, PathError};
use super::{
    FileHandle, FileSystem, FileType, FsError, Identity, OpenFlags, Owner, Permissions,
};

// ---------------------------------------------------------------------------
// The path rules
// ---------------------------------------------------------------------------

#[test]
fn the_root_is_a_single_separator() {
    let path = Path::parse("/").expect("the root is a path");
    assert!(path.is_root());
    assert_eq!(path.len(), 0);
    assert_eq!(path.to_string(), "/");
}

#[test]
fn an_empty_path_is_refused() {
    assert_eq!(Path::parse(""), Err(PathError::Empty));
}

#[test]
fn a_path_is_split_into_components() {
    let path = Path::parse("/bin/hello").expect("the path is valid");
    assert_eq!(path.components().len(), 2);
    assert_eq!(path.components()[0], "bin");
    assert_eq!(path.components()[1], "hello");
    assert_eq!(path.file_name(), Some("hello"));
    assert_eq!(path.to_string(), "/bin/hello");
}

#[test]
fn repeated_separators_are_collapsed() {
    assert_eq!(
        Path::parse("/bin//hello")
            .expect("the path is valid")
            .to_string(),
        "/bin/hello"
    );
    assert_eq!(
        Path::parse("//bin///hello//")
            .expect("the path is valid")
            .to_string(),
        "/bin/hello"
    );
}

#[test]
fn a_trailing_separator_is_ignored() {
    assert_eq!(
        Path::parse("/bin/hello/")
            .expect("the path is valid")
            .to_string(),
        "/bin/hello"
    );
}

#[test]
fn the_current_directory_does_not_change_the_path() {
    assert_eq!(
        Path::parse("/bin/./hello")
            .expect("the path is valid")
            .to_string(),
        "/bin/hello"
    );
    assert_eq!(
        Path::parse("/.").expect("the path is valid").to_string(),
        "/"
    );
}

#[test]
fn the_parent_directory_is_resolved() {
    assert_eq!(
        Path::parse("/bin/../hello")
            .expect("the path is valid")
            .to_string(),
        "/hello"
    );
    assert_eq!(
        Path::parse("/bin/sh/../hello")
            .expect("the path is valid")
            .to_string(),
        "/bin/hello"
    );
}

#[test]
fn the_parent_of_the_root_is_the_root() {
    assert_eq!(
        Path::parse("/..").expect("the path is valid").to_string(),
        "/"
    );
    assert_eq!(
        Path::parse("/../..")
            .expect("the path is valid")
            .to_string(),
        "/"
    );
}

#[test]
fn a_relative_path_is_resolved_against_the_root() {
    assert_eq!(
        Path::parse("bin/hello")
            .expect("the path is valid")
            .to_string(),
        "/bin/hello"
    );
    assert_eq!(
        Path::parse("hello").expect("the path is valid").to_string(),
        "/hello"
    );
}

#[test]
fn a_path_that_holds_a_nul_byte_is_refused() {
    assert_eq!(Path::parse("/bin\0hello"), Err(PathError::InvalidCharacter));
}

#[test]
fn a_path_that_is_too_long_is_refused() {
    let long = format!("/{}", "a".repeat(MAX_PATH_LENGTH));
    assert_eq!(Path::parse(&long), Err(PathError::TooLong));
}

#[test]
fn a_component_that_is_too_long_is_refused() {
    let long = format!("/{}", "a".repeat(MAX_NAME_LENGTH + 1));
    assert_eq!(Path::parse(&long), Err(PathError::InvalidComponent));
}

#[test]
fn the_parent_of_a_path_is_the_path_without_its_name() {
    let path = Path::parse("/bin/hello").expect("the path is valid");
    let parent = path.parent().expect("the path has a parent");
    assert_eq!(parent.to_string(), "/bin");
    assert!(
        Path::parse("/")
            .expect("the root is a path")
            .parent()
            .is_none()
    );
}

#[test]
fn a_name_can_be_appended_to_a_path() {
    let path = Path::parse("/bin").expect("the path is valid");
    let child = path.join("hello").expect("the name is valid");
    assert_eq!(child.to_string(), "/bin/hello");
    assert_eq!(path.join(""), Err(PathError::InvalidComponent));
    assert_eq!(path.join(".."), Err(PathError::InvalidComponent));
    assert_eq!(path.join("a/b"), Err(PathError::InvalidComponent));
}

// ---------------------------------------------------------------------------
// The in-memory filesystem
// ---------------------------------------------------------------------------

/// A mounted filesystem with an empty root.
fn mounted() -> MemFs {
    let mut fs = MemFs::new();
    fs.mount().expect("the filesystem mounts");
    fs
}

#[test]
fn a_filesystem_is_not_usable_before_it_is_mounted() {
    let mut fs = MemFs::new();
    assert!(!fs.is_mounted());
    assert_eq!(
        fs.create_file("/a", Permissions::public_read()),
        Err(FsError::NotMounted)
    );
    assert_eq!(fs.open("/a", OpenFlags::read()), Err(FsError::NotMounted));
    assert_eq!(fs.read_dir("/"), Err(FsError::NotMounted));
    assert!(!fs.exists("/a"));
}

#[test]
fn a_filesystem_cannot_be_mounted_twice() {
    let mut fs = mounted();
    assert_eq!(fs.mount(), Err(FsError::AlreadyExists));
}

#[test]
fn a_file_can_be_created_and_found() {
    let mut fs = mounted();
    fs.create_file("/hello", Permissions::public_read())
        .expect("the file is created");

    assert!(fs.exists("/hello"));
    let metadata = fs.stat("/hello").expect("the file has metadata");
    assert_eq!(metadata.file_type, FileType::File);
    assert_eq!(metadata.size, 0);
    assert_eq!(metadata.permissions.owner, Owner::System);
}

#[test]
fn a_file_that_does_not_exist_is_reported() {
    let mut fs = mounted();
    assert_eq!(fs.stat("/nope"), Err(FsError::NotFound));
    assert_eq!(fs.open("/nope", OpenFlags::read()), Err(FsError::NotFound));
    assert_eq!(fs.delete("/nope"), Err(FsError::NotFound));
}

#[test]
fn a_file_cannot_be_created_twice() {
    let mut fs = mounted();
    fs.create_file("/hello", Permissions::public_read())
        .expect("the file is created");
    assert_eq!(
        fs.create_file("/hello", Permissions::public_read()),
        Err(FsError::AlreadyExists)
    );
}

#[test]
fn a_file_needs_a_parent_that_exists() {
    let mut fs = mounted();
    assert_eq!(
        fs.create_file("/bin/hello", Permissions::public_read()),
        Err(FsError::NotFound)
    );
    fs.create_dir("/bin", Permissions::directory())
        .expect("the directory is created");
    fs.create_file("/bin/hello", Permissions::public_read())
        .expect("the file is created");
}

#[test]
fn a_directory_can_be_created_and_listed() {
    let mut fs = mounted();
    fs.create_dir("/bin", Permissions::directory())
        .expect("the directory is created");
    fs.create_file("/bin/hello", Permissions::public_read())
        .expect("the file is created");

    let entries = fs.read_dir("/bin").expect("the directory is listed");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].name, "hello");
    assert_eq!(entries[0].file_type, FileType::File);
}

#[test]
fn a_file_cannot_be_listed_as_a_directory() {
    let mut fs = mounted();
    fs.create_file("/hello", Permissions::public_read())
        .expect("the file is created");
    assert_eq!(fs.read_dir("/hello"), Err(FsError::NotADirectory));
}

#[test]
fn a_directory_cannot_be_opened_as_a_file() {
    let mut fs = mounted();
    fs.create_dir("/bin", Permissions::directory())
        .expect("the directory is created");
    assert_eq!(
        fs.open("/bin", OpenFlags::read()),
        Err(FsError::IsADirectory)
    );
}

#[test]
fn a_file_can_be_written_and_read_back() {
    let mut fs = mounted();
    fs.create_file("/hello", Permissions::system_write())
        .expect("the file is created");

    let handle = fs
        .open("/hello", OpenFlags::read_write())
        .expect("the file opens");
    let written = fs
        .write(handle, b"Hello from Elvaris!")
        .expect("the write succeeds");
    assert_eq!(written, 19);

    let mut buffer = [0u8; 32];
    fs.seek(handle, 0).expect("the seek succeeds");
    let read = fs.read(handle, &mut buffer).expect("the read succeeds");
    assert_eq!(&buffer[..read], b"Hello from Elvaris!");
    fs.close(handle).expect("the handle is released");
}

#[test]
fn reading_at_the_end_of_a_file_returns_nothing() {
    let mut fs = mounted();
    fs.create_file("/hello", Permissions::system_write())
        .expect("the file is created");
    let handle = fs
        .open("/hello", OpenFlags::read_write())
        .expect("the file opens");
    fs.write(handle, b"abc").expect("the write succeeds");
    fs.seek(handle, 0).expect("the seek succeeds");

    let mut buffer = [0u8; 8];
    let read = fs.read(handle, &mut buffer).expect("the read succeeds");
    assert_eq!(read, 3);
    let read = fs.read(handle, &mut buffer).expect("the read succeeds");
    assert_eq!(read, 0);
}

#[test]
fn the_position_of_a_file_moves_with_every_transfer() {
    let mut fs = mounted();
    fs.create_file("/hello", Permissions::system_write())
        .expect("the file is created");
    let handle = fs
        .open("/hello", OpenFlags::read_write())
        .expect("the file opens");
    fs.write(handle, b"abc").expect("the write succeeds");

    let mut buffer = [0u8; 8];
    fs.read(handle, &mut buffer).expect("the read succeeds");
    let read = fs.read(handle, &mut buffer).expect("the read succeeds");
    assert_eq!(read, 0);
}

#[test]
fn a_file_cannot_be_read_when_it_was_opened_for_writing() {
    let mut fs = mounted();
    fs.create_file("/hello", Permissions::system_write())
        .expect("the file is created");
    let handle = fs
        .open("/hello", OpenFlags::write())
        .expect("the file opens");

    let mut buffer = [0u8; 8];
    assert_eq!(fs.read(handle, &mut buffer), Err(FsError::PermissionDenied));
}

#[test]
fn a_file_cannot_be_written_when_it_was_opened_for_reading() {
    let mut fs = mounted();
    fs.create_file("/hello", Permissions::system_write())
        .expect("the file is created");
    let handle = fs
        .open("/hello", OpenFlags::read())
        .expect("the file opens");

    assert_eq!(fs.write(handle, b"abc"), Err(FsError::PermissionDenied));
}

#[test]
fn a_handle_can_be_released_only_once() {
    let mut fs = mounted();
    fs.create_file("/hello", Permissions::public_read())
        .expect("the file is created");
    let handle = fs
        .open("/hello", OpenFlags::read())
        .expect("the file opens");
    assert_eq!(fs.open_handle_count(), 1);

    fs.close(handle).expect("the handle is released");
    assert_eq!(fs.open_handle_count(), 0);
    assert_eq!(fs.close(handle), Err(FsError::InvalidArgument));
}

#[test]
fn an_unknown_handle_is_refused() {
    let mut fs = mounted();
    let handle = FileHandle(9999);
    let mut buffer = [0u8; 4];
    assert_eq!(fs.read(handle, &mut buffer), Err(FsError::InvalidArgument));
    assert_eq!(fs.close(handle), Err(FsError::InvalidArgument));
}

#[test]
fn a_duplicated_handle_shares_its_position() {
    let mut fs = mounted();
    fs.create_file("/hello", Permissions::system_write())
        .expect("the file is created");
    let handle = fs
        .open("/hello", OpenFlags::read_write())
        .expect("the file opens");
    fs.write(handle, b"abcdef").expect("the write succeeds");
    fs.seek(handle, 0).expect("the position moves");

    let copy = fs.duplicate(handle).expect("the handle is duplicated");
    assert_ne!(copy, handle);
    assert_eq!(fs.open_handle_count(), 2);
    let mut buffer = [0u8; 3];
    let read = fs.read(handle, &mut buffer).expect("the read succeeds");
    assert_eq!(&buffer[..read], b"abc");
    // The copy reads where the original stopped: one description.
    let read = fs.read(copy, &mut buffer).expect("the read succeeds");
    assert_eq!(&buffer[..read], b"def");
    // A position that one descriptor moves, the other sees.
    fs.seek(copy, 1).expect("the position moves");
    let read = fs.read(handle, &mut buffer).expect("the read succeeds");
    assert_eq!(&buffer[..read], b"bcd");
    assert_eq!(fs.position(handle), Ok(4));
}

#[test]
fn a_description_lives_until_its_last_descriptor_is_closed() {
    let mut fs = mounted();
    fs.create_file("/hello", Permissions::system_write())
        .expect("the file is created");
    let handle = fs
        .open("/hello", OpenFlags::read_write())
        .expect("the file opens");
    fs.write(handle, b"xyz").expect("the write succeeds");
    fs.seek(handle, 0).expect("the position moves");
    let copy = fs.duplicate(handle).expect("the handle is duplicated");
    fs.close(handle).expect("the original closes");
    let mut buffer = [0u8; 3];
    let read = fs.read(copy, &mut buffer).expect("the copy reads");
    assert_eq!(&buffer[..read], b"xyz");
    assert_eq!(fs.close(handle), Err(FsError::InvalidArgument));
    fs.close(copy).expect("the copy closes");
    assert_eq!(fs.open_handle_count(), 0);
}

#[test]
fn a_descriptor_opened_to_append_writes_at_the_end() {
    let mut fs = mounted();
    fs.create_file("/log", Permissions::system_write())
        .expect("the file is created");
    let handle = fs
        .open("/log", OpenFlags::read_write())
        .expect("the file opens");
    fs.write(handle, b"one").expect("the write succeeds");
    fs.seek(handle, 0).expect("the position moves");
    let flags = OpenFlags {
        append: true,
        ..OpenFlags::write()
    };
    let append = fs.open("/log", flags).expect("the file opens");
    fs.write(append, b"-two").expect("the write succeeds");
    let mut buffer = [0u8; 16];
    let read = fs.read(handle, &mut buffer).expect("the read succeeds");
    assert_eq!(&buffer[..read], b"one-two");
}

#[test]
fn an_exclusive_open_refuses_an_existing_file() {
    let mut fs = mounted();
    let flags = OpenFlags {
        exclusive: true,
        ..OpenFlags::create()
    };
    let handle = fs.open("/new", flags).expect("the file is created");
    fs.close(handle).expect("the file closes");
    assert_eq!(fs.open("/new", flags), Err(FsError::AlreadyExists));
}

#[test]
fn a_file_can_be_deleted() {
    let mut fs = mounted();
    fs.create_file("/hello", Permissions::public_read())
        .expect("the file is created");
    fs.delete("/hello").expect("the file is deleted");
    assert!(!fs.exists("/hello"));
}

#[test]
fn a_directory_that_is_not_empty_cannot_be_deleted() {
    let mut fs = mounted();
    fs.create_dir("/bin", Permissions::directory())
        .expect("the directory is created");
    fs.create_file("/bin/hello", Permissions::public_read())
        .expect("the file is created");

    assert_eq!(fs.delete("/bin"), Err(FsError::NotEmpty));
    fs.delete("/bin/hello").expect("the file is deleted");
    fs.delete("/bin").expect("the directory is deleted");
    assert!(!fs.exists("/bin"));
}

#[test]
fn opening_a_file_that_does_not_exist_can_create_it() {
    let mut fs = mounted();
    let handle = fs
        .open("/new", OpenFlags::create())
        .expect("the file is created");
    fs.close(handle).expect("the handle is released");
    assert!(fs.exists("/new"));
}

#[test]
fn opening_a_file_with_the_truncate_flag_drops_its_content() {
    let mut fs = mounted();
    fs.create_file("/hello", Permissions::system_write())
        .expect("the file is created");
    let handle = fs
        .open("/hello", OpenFlags::read_write())
        .expect("the file opens");
    fs.write(handle, b"abcdef").expect("the write succeeds");
    fs.close(handle).expect("the handle is released");

    let handle = fs
        .open("/hello", OpenFlags::truncate())
        .expect("the file opens");
    fs.close(handle).expect("the handle is released");

    let metadata = fs.stat("/hello").expect("the file has metadata");
    assert_eq!(metadata.size, 0);
}

#[test]
fn the_permissions_of_a_file_are_refused_when_they_are_not_allowed() {
    let mut fs = mounted();
    fs.create_file("/secret", Permissions::public_read())
        .expect("the file is created");

    // The file may be read but not written.
    assert_eq!(
        fs.open("/secret", OpenFlags::write()),
        Err(FsError::PermissionDenied)
    );
    assert!(fs.open("/secret", OpenFlags::read()).is_ok());
}

#[test]
fn a_file_of_another_user_cannot_be_used() {
    let mut fs = mounted();
    fs.create_file(
        "/private",
        Permissions {
            owner: Owner::User(7),
            read: true,
            write: true,
            execute: false,
            world_read: false,
            world_write: false,
            world_execute: false,
        },
    )
    .expect("the file is created");

    // The filesystem acts as the system, which is not user seven.
    assert_eq!(
        fs.open("/private", OpenFlags::read()),
        Err(FsError::PermissionDenied)
    );

    // The owner may use the file.
    fs.set_identity(Identity { uid: 7, gid: 7 });
    assert!(fs.open("/private", OpenFlags::read()).is_ok());
}

#[test]
fn the_permissions_of_an_object_can_be_changed() {
    let mut fs = mounted();
    fs.create_file("/hello", Permissions::public_read())
        .expect("the file is created");
    assert_eq!(
        fs.open("/hello", OpenFlags::read_write()),
        Err(FsError::PermissionDenied)
    );

    fs.set_permissions("/hello", Permissions::system_write())
        .expect("the permissions are changed");
    assert!(fs.open("/hello", OpenFlags::read_write()).is_ok());
}

#[test]
fn the_image_of_a_filesystem_can_be_written_and_read_back() {
    let mut fs = mounted();
    fs.create_dir("/bin", Permissions::directory())
        .expect("the directory is created");
    fs.create_file("/bin/hello", Permissions::program())
        .expect("the file is created");
    let handle = fs
        .open("/bin/hello", OpenFlags::read_write_create())
        .expect("the file opens");
    fs.write(handle, b"program").expect("the write succeeds");
    fs.close(handle).expect("the handle is released");

    let image = fs.image();
    assert!(image.len() > 8);

    let mut other = MemFs::new();
    other.install_image(&image).expect("the image is installed");
    other.mount().expect("the filesystem mounts");

    assert!(other.exists("/bin"));
    assert!(other.exists("/bin/hello"));

    let handle = other
        .open("/bin/hello", OpenFlags::read())
        .expect("the file opens");
    let mut buffer = [0u8; 16];
    let read = other.read(handle, &mut buffer).expect("the read succeeds");
    assert_eq!(&buffer[..read], b"program");
}

#[test]
fn an_image_that_is_not_an_image_is_refused() {
    let mut fs = MemFs::new();
    assert!(matches!(
        fs.install_image(b"not an image at all, but long enough"),
        Err(FsError::Corrupt)
    ));
    assert_eq!(
        fs.create_file("/a", Permissions::public_read()),
        Err(FsError::NotMounted)
    );
}

#[test]
fn a_filesystem_can_be_unmounted_and_mounted_again() {
    let mut fs = mounted();
    fs.create_file("/hello", Permissions::public_read())
        .expect("the file is created");
    fs.unmount().expect("the filesystem unmounts");
    assert!(!fs.is_mounted());
    assert_eq!(fs.unmount(), Err(FsError::NotMounted));

    fs.mount().expect("the filesystem mounts again");
    assert!(fs.exists("/hello"));
}

#[test]
fn the_names_of_the_entries_are_kept() {
    let mut fs = mounted();
    fs.create_file("/hello", Permissions::public_read())
        .expect("the file is created");
    let entries = fs.read_dir("/").expect("the root is listed");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].name, "hello");
    assert_eq!(entries[0].file_type, FileType::File);
}

#[test]
fn a_long_name_is_accepted_up_to_the_limit() {
    let mut fs = mounted();
    let name = "a".repeat(super::format::NAME_MAX);
    let path = format!("/{name}");
    fs.create_file(&path, Permissions::public_read())
        .expect("the file is created");
    assert!(fs.exists(&path));
    // The medium cannot hold a longer name.
    let long = format!("/{}", "a".repeat(super::format::NAME_MAX + 1));
    assert!(MAX_NAME_LENGTH > super::format::NAME_MAX);
    assert_eq!(
        fs.create_file(&long, Permissions::public_read()),
        Err(FsError::InvalidArgument)
    );
}

#[test]
fn the_size_of_a_file_follows_its_content() {
    let mut fs = mounted();
    fs.create_file("/hello", Permissions::system_write())
        .expect("the file is created");
    let handle = fs
        .open("/hello", OpenFlags::read_write())
        .expect("the file opens");
    fs.write(handle, b"12345").expect("the write succeeds");
    let metadata = fs.stat("/hello").expect("the file has metadata");
    assert_eq!(metadata.size, 5);
}

#[test]
fn an_empty_directory_has_no_entries() {
    let mut fs = mounted();
    fs.create_dir("/empty", Permissions::directory())
        .expect("the directory is created");
    let entries = fs.read_dir("/empty").expect("the directory is listed");
    assert!(entries.is_empty());
}

#[test]
fn a_name_is_a_string_that_can_be_compared() {
    let mut fs = mounted();
    fs.create_file("/hello", Permissions::public_read())
        .expect("the file is created");
    let entries = fs.read_dir("/").expect("the root is listed");
    let names: Vec<String> = entries.into_iter().map(|entry| entry.name).collect();
    assert_eq!(names, vec![String::from("hello")]);
    assert!(
        Path::parse("/hello")
            .expect("the path is valid")
            .is_below(&Path::parse("/").expect("the root is a path"))
    );
}

// ---------------------------------------------------------------------------
// The medium: format, mount, persistence, damage
// ---------------------------------------------------------------------------

use super::format::{self, STATE_CLEAN, STATE_DIRTY};
use crate::block::{BlockDevice, BlockError, MemoryBlockDevice};
use alloc::boxed::Box;
use alloc::sync::Arc;
use spin::Mutex;

/// A device that keeps its bytes in memory and can be shared with the test.
///
/// The device counts the blocks that were written, so a test can check
/// that a write happens only when it is needed.
#[derive(Clone)]
struct SharedDisk {
    bytes: Arc<Mutex<Vec<u8>>>,
    writes: Arc<Mutex<usize>>,
}

impl SharedDisk {
    fn new(sectors: usize) -> Self {
        SharedDisk {
            bytes: Arc::new(Mutex::new(vec![0u8; sectors * 512])),
            writes: Arc::new(Mutex::new(0)),
        }
    }

    fn bytes(&self) -> Vec<u8> {
        self.bytes.lock().clone()
    }

    fn writes(&self) -> usize {
        *self.writes.lock()
    }

    fn reset_writes(&self) {
        *self.writes.lock() = 0;
    }

    /// A view of the disk as a new device, with the same bytes: a reboot.
    fn reopen(&self) -> Self {
        SharedDisk {
            bytes: Arc::new(Mutex::new(self.bytes())),
            writes: Arc::new(Mutex::new(0)),
        }
    }

    fn device(&self) -> Box<dyn BlockDevice> {
        Box::new(self.clone())
    }

    fn superblock_state(&self) -> u32 {
        let bytes = self.bytes.lock();
        u32::from_le_bytes(bytes[0x50..0x54].try_into().unwrap())
    }
}

impl BlockDevice for SharedDisk {
    fn block_size(&self) -> usize {
        512
    }

    fn block_count(&self) -> usize {
        self.bytes.lock().len() / 512
    }

    fn device_id(&self) -> &str {
        "shared"
    }

    fn is_ready(&self) -> bool {
        true
    }

    fn read_block(&self, index: usize, buffer: &mut [u8]) -> Result<(), BlockError> {
        let bytes = self.bytes.lock();
        if index * 512 + buffer.len() > bytes.len() {
            return Err(BlockError::OutOfRange);
        }
        buffer.copy_from_slice(&bytes[index * 512..index * 512 + buffer.len()]);
        Ok(())
    }

    fn write_block(&mut self, index: usize, buffer: &[u8]) -> Result<(), BlockError> {
        let mut bytes = self.bytes.lock();
        if index * 512 + buffer.len() > bytes.len() {
            return Err(BlockError::OutOfRange);
        }
        bytes[index * 512..index * 512 + buffer.len()].copy_from_slice(buffer);
        *self.writes.lock() += 1;
        Ok(())
    }
}

/// Format a fresh medium and mount it.
fn formatted_disk(sectors: usize) -> (SharedDisk, MemFs) {
    let disk = SharedDisk::new(sectors);
    let mut fs = MemFs::format(disk.device(), 100).expect("the medium is formatted");
    fs.mount().expect("the filesystem mounts");
    (disk, fs)
}

fn write_file(fs: &mut MemFs, path: &str, content: &[u8]) {
    fs.create_file(path, Permissions::system_write())
        .expect("the file is created");
    let handle = fs
        .open(path, OpenFlags::read_write())
        .expect("the file opens");
    assert_eq!(
        fs.write(handle, content).expect("the write succeeds"),
        content.len()
    );
    fs.close(handle).expect("the file closes");
}

fn read_file(fs: &mut MemFs, path: &str) -> Vec<u8> {
    let handle = fs.open(path, OpenFlags::read()).expect("the file opens");
    let size = fs.stat(path).expect("the file has metadata").size as usize;
    let mut buffer = vec![0u8; size];
    let mut read = 0;
    while read < size {
        let n = fs.read(handle, &mut buffer[read..]).expect("the read succeeds");
        if n == 0 {
            break;
        }
        read += n;
    }
    fs.close(handle).expect("the file closes");
    buffer
}

#[test]
fn a_formatted_medium_carries_its_tree_across_reboots() {
    let (disk, mut fs) = formatted_disk(4096);
    fs.create_dir("/docs", Permissions::directory())
        .expect("the directory is created");
    write_file(&mut fs, "/docs/readme", b"Elvaris keeps its files");
    write_file(&mut fs, "/big", &[0x5A; 20000]);
    fs.unmount().expect("the filesystem unmounts");
    assert_eq!(disk.superblock_state(), STATE_CLEAN);

    let reopened = disk.reopen();
    let mut fs = MemFs::with_device(reopened.device());
    fs.mount().expect("the medium mounts again");
    assert_eq!(read_file(&mut fs, "/docs/readme"), b"Elvaris keeps its files");
    assert_eq!(read_file(&mut fs, "/big"), vec![0x5A; 20000]);
    let entries = fs.read_dir("/docs").expect("the directory is listed");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].name, "readme");
}

#[test]
fn a_medium_is_marked_dirty_while_it_is_mounted() {
    let (disk, mut fs) = formatted_disk(4096);
    assert_eq!(disk.superblock_state(), STATE_DIRTY);
    fs.sync().expect("the filesystem syncs");
    assert_eq!(disk.superblock_state(), STATE_DIRTY);
    fs.unmount().expect("the filesystem unmounts");
    assert_eq!(disk.superblock_state(), STATE_CLEAN);
}

#[test]
fn a_synced_medium_survives_an_unclean_shutdown() {
    let (disk, mut fs) = formatted_disk(4096);
    write_file(&mut fs, "/kept", b"synced");
    fs.sync().expect("the filesystem syncs");
    // The machine stops without unmounting: the medium is still dirty.
    drop(fs);
    assert_eq!(disk.superblock_state(), STATE_DIRTY);
    let reopened = disk.reopen();
    let mut fs = MemFs::with_device(reopened.device());
    fs.mount().expect("a dirty medium mounts after a check");
    let info = fs.mount_info().expect("the mount is reported");
    assert!(info.recovered_from_dirty);
    assert_eq!(read_file(&mut fs, "/kept"), b"synced");
}

#[test]
fn a_sync_writes_only_the_blocks_that_changed() {
    let (disk, mut fs) = formatted_disk(4096);
    write_file(&mut fs, "/one", &[1u8; 8192]);
    fs.sync().expect("the filesystem syncs");
    disk.reset_writes();
    fs.sync().expect("an unchanged filesystem syncs again");
    assert_eq!(disk.writes(), 0, "nothing changed, so nothing is written");
    write_file(&mut fs, "/two", b"tiny");
    fs.sync().expect("the filesystem syncs");
    assert!(disk.writes() > 0 && disk.writes() < 256, "writes: {}", disk.writes());
}

#[test]
fn a_medium_is_never_formatted_silently() {
    let disk = SharedDisk::new(4096);
    let mut fs = MemFs::with_device(disk.device());
    assert_eq!(fs.mount(), Err(FsError::NotFormatted));
    assert_eq!(disk.writes(), 0);
    assert!(disk.bytes().iter().all(|byte| *byte == 0));
}

#[test]
fn a_foreign_medium_is_not_touched() {
    let disk = SharedDisk::new(4096);
    disk.bytes.lock()[..8].copy_from_slice(b"EXT4\0\0\0\0");
    let mut fs = MemFs::with_device(disk.device());
    assert_eq!(fs.mount(), Err(FsError::Unsupported));
    assert_eq!(disk.writes(), 0);
    assert_eq!(&disk.bytes()[..8], b"EXT4\0\0\0\0");
}

#[test]
fn an_unknown_version_is_not_touched() {
    let disk = SharedDisk::new(4096);
    let mut fs = MemFs::format(disk.device(), 100).expect("the medium is formatted");
    fs.mount().expect("the filesystem mounts");
    fs.unmount().expect("the filesystem unmounts");
    disk.bytes.lock()[0x08..0x0C].copy_from_slice(&99u32.to_le_bytes());
    let writes = disk.writes();
    let mut fs = MemFs::with_device(disk.device());
    assert_eq!(fs.mount(), Err(FsError::Unsupported));
    assert_eq!(disk.writes(), writes);
}

#[test]
fn a_damaged_superblock_is_refused() {
    let (disk, mut fs) = formatted_disk(4096);
    write_file(&mut fs, "/a", b"a");
    fs.unmount().expect("the filesystem unmounts");
    disk.bytes.lock()[0x30] ^= 0x01;
    let mut fs = MemFs::with_device(disk.device());
    assert_eq!(fs.mount(), Err(FsError::Corrupt));
}

#[test]
fn a_damaged_data_block_is_refused_on_mount() {
    let (disk, mut fs) = formatted_disk(4096);
    write_file(&mut fs, "/a", b"the content of the file");
    fs.unmount().expect("the filesystem unmounts");
    // Find the data block of the file: the first block after the metadata.
    let data_start = u64::from_le_bytes(disk.bytes.lock()[0x44..0x4C].try_into().unwrap()) as usize;
    disk.bytes.lock()[data_start * 4096 + 1] ^= 0x80;
    let mut fs = MemFs::with_device(disk.device());
    assert_eq!(fs.mount(), Err(FsError::Corrupt));
}

#[test]
fn a_damaged_inode_is_refused_on_mount() {
    let (disk, mut fs) = formatted_disk(4096);
    write_file(&mut fs, "/a", b"a");
    fs.unmount().expect("the filesystem unmounts");
    let inode_start =
        u64::from_le_bytes(disk.bytes.lock()[0x24..0x2C].try_into().unwrap()) as usize;
    // The second inode (the file) is damaged.
    disk.bytes.lock()[inode_start * 4096 + format::INODE_SIZE + 0x20] ^= 0x10;
    let mut fs = MemFs::with_device(disk.device());
    assert_eq!(fs.mount(), Err(FsError::Corrupt));
}

#[test]
fn a_medium_that_is_too_short_is_refused() {
    let (disk, mut fs) = formatted_disk(4096);
    write_file(&mut fs, "/a", b"a");
    fs.unmount().expect("the filesystem unmounts");
    let truncated = SharedDisk::new(2048);
    truncated
        .bytes
        .lock()
        .copy_from_slice(&disk.bytes.lock()[..2048 * 512]);
    let mut fs = MemFs::with_device(truncated.device());
    assert_eq!(fs.mount(), Err(FsError::Corrupt));
}

#[test]
fn an_interrupted_format_leaves_a_medium_that_is_not_mounted() {
    let disk = SharedDisk::new(4096);
    let mut fs = MemFs::format(disk.device(), 100).expect("the medium is formatted");
    fs.mount().expect("the filesystem mounts");
    write_file(&mut fs, "/a", b"abc");
    fs.unmount().expect("the filesystem unmounts");
    // The power was cut right after the superblock was written: every other
    // block of the format is still zero.
    for byte in disk.bytes.lock()[4096..].iter_mut() {
        *byte = 0;
    }
    let mut fs = MemFs::with_device(disk.device());
    assert_eq!(fs.mount(), Err(FsError::Corrupt));
    assert!(!fs.exists("/a"));
}

#[test]
fn a_full_medium_reports_full_and_keeps_the_files_it_has() {
    // 16 blocks is the smallest medium; it has very little room.
    let disk = SharedDisk::new(128);
    let mut fs = MemFs::format(disk.device(), 100).expect("the medium is formatted");
    fs.mount().expect("the filesystem mounts");
    write_file(&mut fs, "/keep", b"kept");
    fs.create_file("/grow", Permissions::system_write())
        .expect("the file is created");
    let handle = fs
        .open("/grow", OpenFlags::read_write())
        .expect("the file opens");
    let mut written = 0usize;
    loop {
        match fs.write(handle, &[7u8; 4096]) {
            Ok(_) => written += 1,
            Err(FsError::Full) => break,
            Err(other) => panic!("unexpected error: {other:?}"),
        }
        assert!(written < 64, "the medium never fills");
    }
    fs.close(handle).expect("the file closes");
    assert_eq!(read_file(&mut fs, "/keep"), b"kept");
    // The failed writes left no partial block behind.
    assert_eq!(read_file(&mut fs, "/grow").len(), written * 4096);
    fs.unmount().expect("the filesystem unmounts");
}

#[test]
fn a_rename_and_a_truncate_persist() {
    let (disk, mut fs) = formatted_disk(4096);
    write_file(&mut fs, "/old", b"0123456789");
    fs.rename("/old", "/new").expect("the file is renamed");
    let handle = fs
        .open("/new", OpenFlags::read_write())
        .expect("the file opens");
    fs.truncate(handle, 4).expect("the file is truncated");
    fs.close(handle).expect("the file closes");
    fs.unmount().expect("the filesystem unmounts");
    let mut fs = MemFs::with_device(disk.reopen().device());
    fs.mount().expect("the medium mounts again");
    assert!(!fs.exists("/old"));
    assert_eq!(read_file(&mut fs, "/new"), b"0123");
}

#[test]
fn the_owner_and_the_permissions_persist() {
    let (disk, mut fs) = formatted_disk(4096);
    write_file(&mut fs, "/owned", b"data");
    fs.set_permissions("/owned", Permissions::public_execute())
        .expect("the permissions change");
    fs.set_owner("/owned", 1000, 2000).expect("the owner changes");
    fs.unmount().expect("the filesystem unmounts");
    let mut fs = MemFs::with_device(disk.reopen().device());
    fs.mount().expect("the medium mounts again");
    let metadata = fs.stat("/owned").expect("the file has metadata");
    assert_eq!(metadata.owner, Owner::UserGroup { uid: 1000, gid: 2000 });
    let permissions = metadata.permissions;
    assert_eq!(permissions.owner, Owner::UserGroup { uid: 1000, gid: 2000 });
    assert!(permissions.read && !permissions.write && permissions.execute);
    assert!(permissions.world_read && !permissions.world_write && permissions.world_execute);
}

#[test]
fn the_timestamps_persist() {
    static NOW: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(1000);
    fn clock() -> u64 {
        NOW.fetch_add(1, core::sync::atomic::Ordering::Relaxed)
    }
    let (disk, mut fs) = formatted_disk(4096);
    fs.set_clock(clock);
    write_file(&mut fs, "/stamped", b"x");
    let before = fs.timestamps("/stamped").expect("the file has timestamps");
    assert!(before.created > 0 && before.modified > 0 && before.accessed > 0);
    fs.unmount().expect("the filesystem unmounts");
    let mut fs = MemFs::with_device(disk.reopen().device());
    fs.mount().expect("the medium mounts again");
    let after = fs.timestamps("/stamped").expect("the file has timestamps");
    assert_eq!(before, after);
}

#[test]
fn a_dirty_medium_with_lost_blocks_is_repaired_on_mount() {
    let (disk, mut fs) = formatted_disk(4096);
    write_file(&mut fs, "/a", b"hello");
    fs.unmount().expect("the filesystem unmounts");
    // Mark a free block as allocated in the bitmap without naming it.
    let bitmap_start =
        u64::from_le_bytes(disk.bytes.lock()[0x18..0x20].try_into().unwrap()) as usize;
    let superblock_state = disk.superblock_state();
    assert_eq!(superblock_state, STATE_CLEAN);
    let blocks = disk.block_count() / 8;
    let last = blocks - 1;
    disk.bytes.lock()[bitmap_start * 4096 + last / 8] |= 1 << (last % 8);
    // Mark the medium dirty so the mount runs the full check.
    disk.bytes.lock()[0x50..0x54].copy_from_slice(&STATE_DIRTY.to_le_bytes());
    // Fix the superblock checksum so the superblock itself is valid.
    let mut superblock = [0u8; 4096];
    superblock.copy_from_slice(&disk.bytes.lock()[..4096]);
    let checksum = format::crc32(&superblock[..0x3FC]);
    disk.bytes.lock()[0x3FC..0x400].copy_from_slice(&checksum.to_le_bytes());
    let mut fs = MemFs::with_device(disk.device());
    fs.mount().expect("the medium mounts and is repaired");
    let info = fs.mount_info().expect("the mount is reported");
    assert!(info.recovered_from_dirty);
    assert_eq!(info.lost_blocks, 1);
    assert_eq!(read_file(&mut fs, "/a"), b"hello");
}

#[test]
fn a_read_only_filesystem_refuses_every_change() {
    let mut fs = mounted();
    fs.create_file("/a", Permissions::public_read())
        .expect("the file is created");
    fs.set_read_only(true);
    assert_eq!(
        fs.create_file("/b", Permissions::public_read()),
        Err(FsError::ReadOnly)
    );
    assert_eq!(fs.delete("/a"), Err(FsError::ReadOnly));
    assert_eq!(
        fs.open("/a", OpenFlags::read_write()),
        Err(FsError::ReadOnly)
    );
    assert_eq!(fs.rename("/a", "/b"), Err(FsError::ReadOnly));
    assert!(fs.exists("/a"));
}

#[test]
fn an_in_memory_filesystem_keeps_its_medium() {
    let fs = MemFs::new();
    assert_eq!(fs.medium(), super::Medium::Memory);
    let fs = MemFs::with_blocks(64);
    assert_eq!(fs.medium(), super::Medium::Disk);
    let device = MemoryBlockDevice::new(64);
    assert_eq!(device.block_count(), 64);
}
