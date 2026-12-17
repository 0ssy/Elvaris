//! Option parsing and argument checks shared by the programs of the
//! userland (Phase 10).
//!
//! This module is `core`-only and allocates nothing. The same file is
//! compiled into the kernel (where its host tests run as `commands::tests`)
//! and into the `userland` crate (`#[path]` in `userland/src/lib.rs`), so
//! the logic the tests exercise is the logic the programs run.
//!
//! Every program of the userland follows the same rules:
//!
//! - a missing argument, a wrong number of arguments or an unknown option
//!   prints the usage text and ends with status 2 ([`EXIT_USAGE`]);
//! - a failed operation (missing file, permission denied, ...) prints a
//!   message with the path and the text of the error, and ends with status
//!   1 ([`EXIT_FAILURE`]);
//! - a successful command ends with status 0 ([`EXIT_SUCCESS`]);
//! - a list of names holds at most [`MAX_NAMES`] entries; a longer list is
//!   rejected before anything is done.

#![allow(dead_code)]

/// The exit status of a successful command.
pub const EXIT_SUCCESS: i32 = 0;

/// The exit status of a command whose operation failed.
pub const EXIT_FAILURE: i32 = 1;

/// The exit status of a command used the wrong way.
pub const EXIT_USAGE: i32 = 2;

/// The most names one command takes.
pub const MAX_NAMES: usize = 16;

/// The size of the buffer of `dmesg`.
pub const DMESG_BUFFER: usize = 4096;

/// Why the arguments of a command were rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandError {
    /// The number of arguments is not the one the command takes.
    Usage,
    /// An argument that starts with `-` is not an option of the command.
    UnknownOption,
    /// More names than [`MAX_NAMES`].
    TooManyNames,
    /// A number is not written in decimal, or is too large.
    NotANumber,
    /// A mode is not a number in octal from 0 to 7.
    NotAMode,
    /// An owner is not `uid` or `uid:gid`.
    NotAnOwner,
}

impl CommandError {
    pub const fn description(self) -> &'static str {
        match self {
            CommandError::Usage => "usage",
            CommandError::UnknownOption => "unknown option",
            CommandError::TooManyNames => "too many names on one line",
            CommandError::NotANumber => "not a number",
            CommandError::NotAMode => "not a mode from 0 to 7 in octal",
            CommandError::NotAnOwner => "not an owner uid or uid:gid",
        }
    }
}

/// A list of at most [`MAX_NAMES`] names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Names<'a> {
    names: [&'a str; MAX_NAMES],
    count: usize,
}

impl<'a> Names<'a> {
    pub const fn empty() -> Self {
        Names { names: [""; MAX_NAMES], count: 0 }
    }

    fn push(&mut self, name: &'a str) -> Result<(), CommandError> {
        if self.count == MAX_NAMES {
            return Err(CommandError::TooManyNames);
        }
        self.names[self.count] = name;
        self.count += 1;
        Ok(())
    }

    pub fn as_slice(&self) -> &[&'a str] {
        &self.names[..self.count]
    }

    pub fn len(&self) -> usize {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }
}

/// Whether a word is an option: it starts with `-` and is not `-` itself.
fn is_option(word: &str) -> bool {
    word.starts_with('-') && word.len() > 1
}

/// Parse a decimal number.
pub fn parse_number(text: &str) -> Option<u64> {
    if text.is_empty() {
        return None;
    }
    let mut value = 0u64;
    for byte in text.bytes() {
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value.checked_mul(10)?.checked_add((byte - b'0') as u64)?;
    }
    Some(value)
}

/// Parse a number written in octal.
pub fn parse_octal(text: &str) -> Option<u64> {
    if text.is_empty() {
        return None;
    }
    let mut value = 0u64;
    for byte in text.bytes() {
        if !(b'0'..=b'7').contains(&byte) {
            return None;
        }
        value = value.checked_mul(8)?.checked_add((byte - b'0') as u64)?;
    }
    Some(value)
}

/// Parse the mode of `chmod`: octal from 0 to 7.
pub fn parse_mode(text: &str) -> Result<u64, CommandError> {
    match parse_octal(text) {
        Some(mode) if mode <= 7 => Ok(mode),
        _ => Err(CommandError::NotAMode),
    }
}

/// Parse the owner of `chown`: `uid` or `uid:gid`.
pub fn parse_owner(text: &str) -> Result<(u64, u64), CommandError> {
    match text.split_once(':') {
        Some((uid, gid)) => match (parse_number(uid), parse_number(gid)) {
            (Some(uid), Some(gid)) => Ok((uid, gid)),
            _ => Err(CommandError::NotAnOwner),
        },
        None => parse_number(text).map(|uid| (uid, 0)).ok_or(CommandError::NotAnOwner),
    }
}

/// Parse the number of `exit`: 0 to 255.
pub fn parse_exit_code(text: &str) -> Option<i32> {
    match parse_number(text) {
        Some(value) if value <= 255 => Some(value as i32),
        _ => None,
    }
}

/// The parent directory of an absolute, normalized path: `/` for `/a`,
/// `/a` for `/a/b`.
pub fn parent_path(path: &str) -> &str {
    match path.rfind('/') {
        Some(0) | None => "/",
        Some(position) => &path[..position],
    }
}

/// Require exactly `count` arguments.
pub fn expect_count(arguments: &[&str], count: usize) -> Result<(), CommandError> {
    if arguments.len() == count {
        Ok(())
    } else {
        Err(CommandError::Usage)
    }
}

/// Require at most `count` arguments.
pub fn expect_at_most(arguments: &[&str], count: usize) -> Result<(), CommandError> {
    if arguments.len() <= count {
        Ok(())
    } else {
        Err(CommandError::Usage)
    }
}

/// The options of `rm`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemoveOptions<'a> {
    pub force: bool,
    pub recursive: bool,
    pub names: Names<'a>,
}

/// `rm [-f] [-r|-R] name...`: at least one name, options before or after
/// the names, no other option.
pub fn parse_remove<'a>(arguments: &[&'a str]) -> Result<RemoveOptions<'a>, CommandError> {
    let mut options = RemoveOptions { force: false, recursive: false, names: Names::empty() };
    for argument in arguments {
        match *argument {
            "-f" => options.force = true,
            "-r" | "-R" => options.recursive = true,
            other if is_option(other) => return Err(CommandError::UnknownOption),
            other => options.names.push(other)?,
        }
    }
    if options.names.is_empty() {
        return Err(CommandError::Usage);
    }
    Ok(options)
}

/// The options of `mkdir`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MkdirOptions<'a> {
    pub parents: bool,
    pub names: Names<'a>,
}

/// `mkdir [-p] name...`: at least one name.
pub fn parse_mkdir<'a>(arguments: &[&'a str]) -> Result<MkdirOptions<'a>, CommandError> {
    let mut options = MkdirOptions { parents: false, names: Names::empty() };
    for argument in arguments {
        match *argument {
            "-p" => options.parents = true,
            other if is_option(other) => return Err(CommandError::UnknownOption),
            other => options.names.push(other)?,
        }
    }
    if options.names.is_empty() {
        return Err(CommandError::Usage);
    }
    Ok(options)
}

/// The options of `ls`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LsOptions<'a> {
    pub long: bool,
    /// The paths to list; none means the current directory.
    pub paths: Names<'a>,
}

/// `ls [-l] [path...]`.
pub fn parse_ls<'a>(arguments: &[&'a str]) -> Result<LsOptions<'a>, CommandError> {
    let mut options = LsOptions { long: false, paths: Names::empty() };
    for argument in arguments {
        match *argument {
            "-l" => options.long = true,
            other if is_option(other) => return Err(CommandError::UnknownOption),
            other => options.paths.push(other)?,
        }
    }
    Ok(options)
}

/// How many bytes `dmesg` writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DmesgLimit {
    /// The whole buffer.
    All,
    /// The newest `count` bytes.
    Bytes(usize),
}

/// `dmesg [-n count]`: `count` is a number of at least 1, limited to the
/// buffer.
pub fn parse_dmesg(arguments: &[&str]) -> Result<DmesgLimit, CommandError> {
    match arguments {
        [] => Ok(DmesgLimit::All),
        ["-n", count] => match parse_number(count) {
            Some(value) if value > 0 => Ok(DmesgLimit::Bytes((value as usize).min(DMESG_BUFFER))),
            Some(_) => Err(CommandError::NotANumber),
            None => Err(CommandError::NotANumber),
        },
        ["-n"] => Err(CommandError::Usage),
        _ => Err(CommandError::Usage),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_parsed_with_bounds() {
        assert_eq!(parse_number("0"), Some(0));
        assert_eq!(parse_number("123"), Some(123));
        assert_eq!(parse_number(""), None);
        assert_eq!(parse_number("+1"), None);
        assert_eq!(parse_number("-1"), None);
        assert_eq!(parse_number("1x"), None);
        assert_eq!(parse_number("99999999999999999999999"), None, "an overflow is not a number");
        assert_eq!(parse_octal("777"), Some(0o777));
        assert_eq!(parse_octal("8"), None);
        assert_eq!(parse_octal(""), None);
    }

    #[test]
    fn the_mode_of_chmod_is_octal_from_0_to_7() {
        assert_eq!(parse_mode("0"), Ok(0));
        assert_eq!(parse_mode("5"), Ok(5));
        assert_eq!(parse_mode("7"), Ok(7));
        assert_eq!(parse_mode("10"), Err(CommandError::NotAMode));
        assert_eq!(parse_mode("8"), Err(CommandError::NotAMode));
        assert_eq!(parse_mode("rwx"), Err(CommandError::NotAMode));
        assert_eq!(parse_mode(""), Err(CommandError::NotAMode));
    }

    #[test]
    fn the_owner_of_chown_is_a_uid_or_a_uid_and_gid() {
        assert_eq!(parse_owner("7"), Ok((7, 0)));
        assert_eq!(parse_owner("7:9"), Ok((7, 9)));
        assert_eq!(parse_owner("0:0"), Ok((0, 0)));
        assert_eq!(parse_owner("x"), Err(CommandError::NotAnOwner));
        assert_eq!(parse_owner("1:x"), Err(CommandError::NotAnOwner));
        assert_eq!(parse_owner(":1"), Err(CommandError::NotAnOwner));
        assert_eq!(parse_owner(""), Err(CommandError::NotAnOwner));
    }

    #[test]
    fn the_exit_code_is_0_to_255() {
        assert_eq!(parse_exit_code("0"), Some(0));
        assert_eq!(parse_exit_code("255"), Some(255));
        assert_eq!(parse_exit_code("256"), None);
        assert_eq!(parse_exit_code("x"), None);
        assert_eq!(parse_exit_code("-1"), None);
    }

    #[test]
    fn the_parent_of_a_path_is_the_directory_that_holds_it() {
        assert_eq!(parent_path("/a"), "/");
        assert_eq!(parent_path("/a/b"), "/a");
        assert_eq!(parent_path("/a/b/c"), "/a/b");
        assert_eq!(parent_path("/"), "/");
    }

    #[test]
    fn rm_takes_force_and_recursive_options_and_names() {
        let options = parse_remove(&["-r", "/tmp/a", "/tmp/b"]).unwrap();
        assert!(options.recursive);
        assert!(!options.force);
        assert_eq!(options.names.as_slice(), ["/tmp/a", "/tmp/b"]);

        let options = parse_remove(&["/tmp/a", "-f", "-R"]).unwrap();
        assert!(options.force && options.recursive);

        assert_eq!(parse_remove(&[]), Err(CommandError::Usage));
        assert_eq!(parse_remove(&["-f"]), Err(CommandError::Usage));
        assert_eq!(parse_remove(&["-x", "/a"]), Err(CommandError::UnknownOption));
        assert_eq!(parse_remove(&["--"]), Err(CommandError::UnknownOption));
        assert_eq!(parse_remove(&["-"]).unwrap().names.as_slice(), ["-"]);
    }

    #[test]
    fn rm_rejects_more_names_than_the_bound() {
        let names: Vec<&str> = (0..MAX_NAMES + 1).map(|_| "/tmp/a").collect();
        assert_eq!(parse_remove(&names), Err(CommandError::TooManyNames));
        assert_eq!(parse_remove(&names[..MAX_NAMES]).unwrap().names.len(), MAX_NAMES);
    }

    #[test]
    fn mkdir_takes_the_parent_option_and_names() {
        let options = parse_mkdir(&["-p", "/a/b"]).unwrap();
        assert!(options.parents);
        assert_eq!(options.names.as_slice(), ["/a/b"]);
        assert_eq!(parse_mkdir(&[]), Err(CommandError::Usage));
        assert_eq!(parse_mkdir(&["-x", "/a"]), Err(CommandError::UnknownOption));
    }

    #[test]
    fn ls_takes_the_long_option_and_paths() {
        let options = parse_ls(&["-l", "/tmp", "/bin"]).unwrap();
        assert!(options.long);
        assert_eq!(options.paths.as_slice(), ["/tmp", "/bin"]);
        assert!(parse_ls(&[]).unwrap().paths.is_empty());
        assert_eq!(parse_ls(&["-z"]), Err(CommandError::UnknownOption));
        let names: Vec<&str> = (0..MAX_NAMES + 1).map(|_| "/tmp").collect();
        assert_eq!(parse_ls(&names), Err(CommandError::TooManyNames));
    }

    #[test]
    fn dmesg_takes_a_limit_of_bytes() {
        assert_eq!(parse_dmesg(&[]), Ok(DmesgLimit::All));
        assert_eq!(parse_dmesg(&["-n", "10"]), Ok(DmesgLimit::Bytes(10)));
        assert_eq!(parse_dmesg(&["-n", "100000"]), Ok(DmesgLimit::Bytes(DMESG_BUFFER)));
        assert_eq!(parse_dmesg(&["-n", "0"]), Err(CommandError::NotANumber));
        assert_eq!(parse_dmesg(&["-n", "x"]), Err(CommandError::NotANumber));
        assert_eq!(parse_dmesg(&["-n"]), Err(CommandError::Usage));
        assert_eq!(parse_dmesg(&["10"]), Err(CommandError::Usage));
        assert_eq!(parse_dmesg(&["-n", "1", "2"]), Err(CommandError::Usage));
    }

    #[test]
    fn the_number_of_arguments_is_checked() {
        assert_eq!(expect_count(&["a", "b"], 2), Ok(()));
        assert_eq!(expect_count(&["a"], 2), Err(CommandError::Usage));
        assert_eq!(expect_count(&["a", "b", "c"], 2), Err(CommandError::Usage));
        assert_eq!(expect_at_most(&[], 1), Ok(()));
        assert_eq!(expect_at_most(&["a", "b"], 1), Err(CommandError::Usage));
    }

    #[test]
    fn every_error_has_a_description() {
        for error in [
            CommandError::Usage,
            CommandError::UnknownOption,
            CommandError::TooManyNames,
            CommandError::NotANumber,
            CommandError::NotAMode,
            CommandError::NotAnOwner,
        ] {
            assert!(!error.description().is_empty());
        }
    }
}
