//! `sh` is the shell of the machine.
//!
//! The shell reads a line from the console and parses it with the parser of
//! `userland::shell` (the file `Kernel/src/shell.rs`, tested on the host).
//! A line holds up to four commands separated by `;`. A line that is empty,
//! or that starts with `#`, is ignored. A line that the parser rejects is
//! reported and not run at all.
//!
//! # Commands
//!
//! The first word of a command names it: a built-in command of the shell, or
//! a program of `/bin` (or a path with a separator). A program runs as a
//! child process; the shell waits for it, reaps it and writes
//! `exit status: N`. The shell keeps working after a program fails.
//!
//! # Exit status
//!
//! Every command has an exit status: 0 for success, 1 for a failed
//! operation, 2 for a misuse, 126 for a command that cannot be executed and
//! 127 for a command that does not exist. `$?` in a later word is replaced
//! by the status of the previous command.
//!
//! # Redirection
//!
//! `command > file` truncates the file and writes the standard output of the
//! command into it. `command >> file` appends. `command < file` makes the
//! file the standard input. The shell opens the file and passes the
//! descriptor to the child (or to itself for a built-in) with `dup2`, so a
//! program and a built-in are redirected in the same way. The standard error
//! is not redirected. A redirection that cannot be opened stops the command
//! with status 1.
//!
//! # Bounds
//!
//! A line of at most 256 bytes; a longer line is discarded by the kernel and
//! the shell says so. At most 32 words per command, each of at most 255
//! bytes; at most 256 bytes of arguments for one program. A command that
//! exceeds a bound is rejected and not run.

#![no_std]
#![no_main]

use userland::{
    PathText, STDIN, STDOUT, cwd, eprintln, errno, flags, normalize, print, println, set_cwd, stat,
};
use userland::shell::{Command, EXIT_CANNOT_EXECUTE, EXIT_FAILURE, EXIT_NOT_FOUND, EXIT_USAGE, MAX_LINE};

const HELP: &str = "commands: help pwd cd echo mem sync clear true false exit shutdown reboot\n\
programs: ls cat mkdir rm touch cp mv chmod chown ps kill dmesg mount umount mkfs runas\n\
redirection: command > file, command >> file, command < file\n\
sequence: command ; command\n\
status: $? is the exit status of the previous command\n";
const PROMPT: &str = "sh> ";

fn user_main(_arguments: &[&str]) -> i32 {
    print!("Elvaris shell. Type help for the commands.\n");
    let mut line = [0u8; MAX_LINE];
    // The status of the last command, for `$?`.
    let mut last_status: i32 = 0;
    loop {
        print!("{}", PROMPT);
        let length = match userland::read_line(&mut line) {
            Ok(0) => {
                // The console has nothing more to say: the shell ends.
                println!("");
                return 0;
            }
            Ok(length) => length,
            Err(error) => {
                println!("");
                println!("sh: the console could not be read: {}", errno::text(error));
                return 1;
            }
        };
        if length > line.len() {
            // The kernel discarded the whole line: it is too long.
            println!("");
            eprintln!("sh: the line is longer than {} bytes; it was discarded", line.len());
            last_status = EXIT_USAGE;
            continue;
        }
        let text = match core::str::from_utf8(&line[..length]) {
            Ok(text) => text,
            Err(_) => {
                eprintln!("sh: the line is not text");
                last_status = EXIT_USAGE;
                continue;
            }
        };
        let segments = match userland::shell::split(text) {
            Ok(segments) => segments,
            Err(error) => {
                eprintln!("sh: {}", error);
                last_status = EXIT_USAGE;
                continue;
            }
        };
        // Each command is parsed when it runs, so `$?` expands to the
        // status of the command that ran before it.
        for segment in segments.as_slice() {
            let parsed = match userland::shell::parse(segment, last_status) {
                Ok(parsed) => parsed,
                Err(error) => {
                    eprintln!("sh: {}", error);
                    last_status = EXIT_USAGE;
                    continue;
                }
            };
            for command in parsed.commands() {
                match run_command(&parsed, command) {
                    Action::Continue(status) => last_status = status,
                    Action::Exit(status) => return status,
                }
            }
        }
    }
}

enum Action {
    Continue(i32),
    Exit(i32),
}

fn is_builtin(name: &str) -> bool {
    matches!(
        name,
        "help" | "pwd" | "cd" | "exit" | "echo" | "clear" | "true" | "false" | "mem" | "sync"
            | "shutdown" | "reboot"
    )
}

fn run_command(parsed: &userland::shell::Parsed, command: &Command) -> Action {
    let builtin = parsed.name(command).is_none_or(is_builtin);
    if !builtin {
        return run_redirected(parsed, command);
    }
    let saved = match redirect(parsed, command) {
        Ok(saved) => saved,
        Err((file, error)) => {
            eprintln!("sh: {}: {}", file.as_str(), errno::text(error));
            return Action::Continue(EXIT_FAILURE);
        }
    };
    let action = execute(parsed, command);
    restore(&saved);
    action
}

/// Run a program with the redirections of its command. The files are opened
/// in the shell, the child gets its own handles of them through
/// `spawn_stdio`, and the shell closes its own descriptors before it waits.
fn run_redirected(parsed: &userland::shell::Parsed, command: &Command) -> Action {
    let mut standard = [userland::KEEP_CONSOLE; 3];
    let mut opened = [None; 2];
    if let Some(file) = parsed.input(command) {
        match open_file(file, flags::READ) {
            Ok(fd) => {
                standard[0] = fd;
                opened[0] = Some(fd);
            }
            Err((path, error)) => {
                eprintln!("sh: {}: {}", path.as_str(), errno::text(error));
                return Action::Continue(EXIT_FAILURE);
            }
        }
    }
    if let Some((file, append)) = parsed.output(command) {
        let mode = flags::WRITE | flags::CREATE | if append { flags::APPEND } else { flags::TRUNCATE };
        match open_file(file, mode) {
            Ok(fd) => {
                standard[1] = fd;
                opened[1] = Some(fd);
            }
            Err((path, error)) => {
                close_opened(&opened);
                eprintln!("sh: {}: {}", path.as_str(), errno::text(error));
                return Action::Continue(EXIT_FAILURE);
            }
        }
    }
    let name = parsed.name(command).unwrap_or("");
    let action = run_program(name, parsed.arguments(command), standard);
    close_opened(&opened);
    action
}

fn close_opened(opened: &[Option<u64>; 2]) {
    for fd in opened.iter().flatten() {
        let _ = userland::close(*fd);
    }
}

/// Open `file` and return its descriptor; nothing is replaced in the shell.
fn open_file(file: &str, mode: u64) -> Result<u64, (PathText, u64)> {
    let path = normalize(file).map_err(|error| (PathText::from(file), error))?;
    userland::open(path.as_str(), mode).map_err(|error| (path, error))
}

/// The descriptors that a redirection replaced, so they can be put back.
struct Saved {
    input: Option<u64>,
    output: Option<u64>,
}

fn redirect(parsed: &userland::shell::Parsed, command: &Command) -> Result<Saved, (PathText, u64)> {
    let mut saved = Saved { input: None, output: None };
    if let Some(file) = parsed.input(command) {
        match open_redirect(file, flags::READ, STDIN) {
            Ok(fd) => saved.input = Some(fd),
            Err((path, error)) => return Err((path, error)),
        }
    }
    if let Some((file, append)) = parsed.output(command) {
        let mode = flags::WRITE | flags::CREATE | if append { flags::APPEND } else { flags::TRUNCATE };
        match open_redirect(file, mode, STDOUT) {
            Ok(fd) => saved.output = Some(fd),
            Err((path, error)) => {
                restore(&saved);
                return Err((path, error));
            }
        }
    }
    Ok(saved)
}

/// Open `file` and make it the descriptor `target` of the shell. Returns the
/// descriptor that held the old target, or the path and the error.
fn open_redirect(file: &str, mode: u64, target: u64) -> Result<u64, (PathText, u64)> {
    let fd = open_file(file, mode)?;
    let saved = match userland::dup(target) {
        Ok(saved) => saved,
        Err(error) => {
            let _ = userland::close(fd);
            return Err((PathText::from(file), error));
        }
    };
    if let Err(error) = userland::dup2(fd, target) {
        let _ = userland::close(saved);
        let _ = userland::close(fd);
        return Err((PathText::from(file), error));
    }
    let _ = userland::close(fd);
    Ok(saved)
}

fn restore(saved: &Saved) {
    if let Some(fd) = saved.input {
        let _ = userland::dup2(fd, STDIN);
        let _ = userland::close(fd);
    }
    if let Some(fd) = saved.output {
        let _ = userland::dup2(fd, STDOUT);
        let _ = userland::close(fd);
    }
}

fn execute(parsed: &userland::shell::Parsed, command: &Command) -> Action {
    let Some(name) = parsed.name(command) else {
        // Only a redirection: the file was opened (and truncated) and
        // nothing else runs.
        return Action::Continue(0);
    };
    let mut arguments = parsed.arguments(command);
    match name {
        "help" => {
            print!("{}", HELP);
            Action::Continue(0)
        }
        "pwd" => {
            println!("{}", cwd());
            Action::Continue(0)
        }
        "cd" => {
            let target = arguments.next().map_or("/", |word| word);
            if arguments.next().is_some() {
                eprintln!("sh: cd: too many arguments");
                return Action::Continue(EXIT_USAGE);
            }
            match set_cwd(target) {
                Ok(()) => Action::Continue(0),
                Err(error) => {
                    eprintln!("sh: cd: {}: {}", target, errno::text(error));
                    Action::Continue(EXIT_FAILURE)
                }
            }
        }
        "exit" => {
            // `exit` without a number ends with status 0; `exit N` with a
            // number from 0 to 255 ends with N. `$?` shows the status of the
            // previous command.
            let Some(word) = arguments.next() else {
                return Action::Exit(0);
            };
            if arguments.next().is_some() {
                eprintln!("sh: exit: too many arguments");
                return Action::Continue(EXIT_USAGE);
            }
            match userland::commands::parse_exit_code(word) {
                Some(status) => Action::Exit(status),
                None => {
                    eprintln!("sh: exit: {}: not a number from 0 to 255", word);
                    Action::Continue(EXIT_USAGE)
                }
            }
        }
        "echo" => {
            let mut newline = true;
            let mut first = arguments.next();
            if first == Some("-n") {
                newline = false;
                first = arguments.next();
            }
            // The words are written one by one: no word is cut, and the
            // text does not pass through a fixed buffer.
            let words = first.into_iter().chain(arguments);
            let mut failed = false;
            for (index, word) in words.enumerate() {
                let space = if index > 0 { " " } else { "" };
                failed |= userland::write(STDOUT, space.as_bytes()).is_err()
                    || userland::write(STDOUT, word.as_bytes()).is_err();
            }
            if newline {
                failed |= userland::write(STDOUT, b"\n").is_err();
            }
            if failed {
                eprintln!("sh: echo: the output could not be written");
                Action::Continue(EXIT_FAILURE)
            } else {
                Action::Continue(0)
            }
        }
        "clear" => {
            print!("\x1b[2J\x1b[H");
            Action::Continue(0)
        }
        "true" => Action::Continue(0),
        "false" => Action::Continue(1),
        "mem" => match userland::memory_info() {
            Ok(info) => {
                println!("memory: {} frames total, {} used, {} free", info.total, info.used, info.free);
                Action::Continue(0)
            }
            Err(error) => {
                eprintln!("sh: mem: {}", errno::text(error));
                Action::Continue(EXIT_FAILURE)
            }
        },
        "sync" => match userland::sync() {
            Ok(()) => Action::Continue(0),
            Err(error) => {
                eprintln!("sh: sync: {}", errno::text(error));
                Action::Continue(EXIT_FAILURE)
            }
        },
        "shutdown" => {
            let _ = userland::shutdown();
            Action::Exit(0)
        }
        "reboot" => {
            let _ = userland::reboot();
            Action::Exit(0)
        }
        // A program reaches the shell through `run_redirected`; this arm
        // keeps the console for the case of a future built-in.
        _ => run_program(name, arguments, [userland::KEEP_CONSOLE; 3]),
    }
}

/// A program of the filesystem: the kernel starts it with the standard
/// descriptors of the command, and the shell waits for it.
fn run_program<'a>(
    name: &str,
    arguments: impl Iterator<Item = &'a str>,
    standard: [u64; 3],
) -> Action {
    let Some(path) = resolve_program(name) else {
        eprintln!("sh: {}: command not found", name);
        return Action::Continue(EXIT_NOT_FOUND);
    };
    let arguments = match join(arguments) {
        Ok(arguments) => arguments,
        Err(()) => {
            eprintln!("sh: {}: the arguments are longer than {} bytes", name, userland::PATH_MAX);
            return Action::Continue(EXIT_USAGE);
        }
    };
    let pid = match userland::spawn_stdio(path.as_str(), arguments.as_str(), standard) {
        Ok(pid) => pid,
        Err(error) => {
            eprintln!("sh: {}: {}", name, errno::text(error));
            return Action::Continue(EXIT_CANNOT_EXECUTE);
        }
    };
    match userland::wait_pid(pid) {
        Ok(code) => {
            println!("exit status: {}", code);
            Action::Continue(code)
        }
        Err(error) => {
            eprintln!("sh: {}: wait: {}", name, errno::text(error));
            Action::Continue(EXIT_FAILURE)
        }
    }
}

/// Join the arguments with spaces, as the kernel expects them. Fails when
/// the text does not fit [`userland::PATH_MAX`] bytes.
fn join<'a>(words: impl Iterator<Item = &'a str>) -> Result<PathText, ()> {
    let mut text = PathText::empty();
    for (index, word) in words.enumerate() {
        if index > 0 && text.len() + 1 > userland::PATH_MAX {
            return Err(());
        }
        if index > 0 {
            text.push(" ");
        }
        if text.len() + word.len() > userland::PATH_MAX {
            return Err(());
        }
        text.push(word);
    }
    Ok(text)
}

fn resolve_program(name: &str) -> Option<PathText> {
    let normalized = normalize(name).ok()?;
    if name.contains('/') {
        return Some(normalized);
    }
    let mut path = PathText::from("/bin/");
    path.push(name);
    if stat(path.as_str()).is_ok() {
        return Some(path);
    }
    None
}

userland::program!();
