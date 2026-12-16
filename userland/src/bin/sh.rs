//! `sh` is the shell of the machine.
//!
//! The shell reads a line from the console, splits it into words and runs
//! the first word: a built-in command of the shell, or a program from the
//! filesystem. A line that is empty, or that starts with `#`, is ignored.
//!
//! # Words and quoting
//!
//! Words are separated by spaces and tabs. A single quote or a double quote
//! keeps the spaces of the words between them. A backslash takes away the
//! special meaning of the next character. The arguments a program gets are
//! separated by spaces, so an argument cannot contain a space.
//!
//! # Redirection
//!
//! `command > file` writes the standard output of the command into the
//! file; `>>` adds to the end of the file. `command < file` reads the
//! standard input of the command from the file. The redirection is made
//! with `open` and `dup2`, so a program of the filesystem and a built-in
//! command are redirected in the same way.
//!
//! # Built-in commands
//!
//! `help`, `pwd`, `cd`, `echo`, `mem`, `clear`, `true`, `false`, `shutdown`,
//! `reboot` and `exit` are built into the shell. Everything else is a
//! program of the filesystem, run with the remaining words as its
//! arguments. When a program ends, the shell writes `exit status: N`.

#![no_std]
#![no_main]

use userland::{PathText, eprintln, 
    Out, STDIN, STDOUT, cwd, errno, flags, normalize, print, println, set_cwd, stat,
};

const HELP: &str = "commands: help pwd cd echo mem sync clear true false exit shutdown reboot\n\
programs: ls cat mkdir rm touch cp mv chmod chown ps kill dmesg mount umount mkfs runas\n\
redirection: command > file, command >> file, command < file\n";
const PROMPT: &str = "sh> ";
const LINE_MAX: usize = 256;
const MAX_WORDS: usize = 32;

struct Line {
    bytes: [u8; LINE_MAX],
    length: usize,
}

/// One command line: the words and the redirections.
struct Command<'a> {
    words: [&'a str; MAX_WORDS],
    count: usize,
    input: Option<&'a str>,
    output: Option<(&'a str, bool)>,
}

fn user_main(_arguments: &[&str]) -> i32 {
    print!("Elvaris shell. Type help for the commands.\n");
    let mut line = Line { bytes: [0; LINE_MAX], length: 0 };
    loop {
        print!("{}", PROMPT);
        let length = match userland::read_line(&mut line.bytes) {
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
        line.length = length;
        let text = match core::str::from_utf8(&line.bytes[..length]) {
            Ok(text) => text,
            Err(_) => {
                println!("sh: the line is not text");
                continue;
            }
        };
        match run_line(text) {
            Action::Continue => {}
            Action::Exit(code) => return code,
        }
    }
}

enum Action {
    Continue,
    Exit(i32),
}

/// Split a line into words. Returns the words and the number of words. A
/// word is never empty; a quote that is not closed makes the words up to
/// the end of the line one word.
fn words(text: &str) -> ([&str; MAX_WORDS], usize) {
    let mut list: [&str; MAX_WORDS] = [""; MAX_WORDS];
    let mut count = 0;
    let mut start: Option<usize> = None;
    let bytes = text.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        match byte {
            b'\'' | b'"' => {
                let quote = byte;
                if start.is_none() {
                    start = Some(index + 1);
                }
                index += 1;
                while index < bytes.len() && bytes[index] != quote {
                    index += 1;
                }
                // The quote ends here, or the line does: the word is
                // everything between.
                if start == Some(index) && quote == b'\'' && index < bytes.len() {
                    // An empty word: make sure it is not lost.
                    if count < MAX_WORDS {
                        list[count] = "";
                        count += 1;
                    }
                }
                index += 1;
                continue;
            }
            b'\\' => {
                if start.is_none() {
                    start = Some(index);
                }
                index += 2;
                continue;
            }
            b' ' | b'\t' => {
                if let Some(begin) = start.take() {
                    if count < MAX_WORDS {
                        list[count] = &text[begin..index];
                        count += 1;
                    }
                }
                index += 1;
                continue;
            }
            _ => {
                if start.is_none() {
                    start = Some(index);
                }
                index += 1;
            }
        }
    }
    if let Some(begin) = start {
        if count < MAX_WORDS {
            list[count] = &text[begin..index];
            count += 1;
        }
    }
    (list, count)
}

/// Take the quotes and the backslashes out of a word.
fn unquote(word: &str) -> PathText {
    let mut out = PathText::empty();
    let bytes = word.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'\'' | b'"' => {
                let quote = bytes[index];
                index += 1;
                while index < bytes.len() && bytes[index] != quote {
                    out.push(&word[index..index + 1]);
                    index += 1;
                }
                index += 1;
            }
            b'\\' if index + 1 < bytes.len() => {
                out.push(&word[index + 1..index + 2]);
                index += 2;
            }
            _ => {
                out.push(&word[index..index + 1]);
                index += 1;
            }
        }
    }
    out
}

/// Parse the redirections out of the words. Returns an error when an
/// operator has no file after it.
fn parse<'a>(list: &'a [&'a str; MAX_WORDS], count: usize) -> Result<Command<'a>, &'static str> {
    let mut command = Command {
        words: [""; MAX_WORDS],
        count: 0,
        input: None,
        output: None,
    };
    let mut index = 0;
    while index < count {
        let word = list[index];
        let (operator, file): (&str, Option<&str>) = if word == "<" || word == ">" || word == ">>" {
            let next = list.get(index + 1).copied();
            (word, next)
        } else if let Some(rest) = word.strip_prefix(">>") {
            (">>", Some(rest))
        } else if let Some(rest) = word.strip_prefix('>') {
            (">", Some(rest))
        } else if let Some(rest) = word.strip_prefix('<') {
            ("<", Some(rest))
        } else {
            if command.count < MAX_WORDS {
                command.words[command.count] = word;
                command.count += 1;
            }
            index += 1;
            continue;
        };
        let Some(file) = file else {
            return Err("the redirection has no file");
        };
        if file.is_empty() {
            return Err("the redirection has no file");
        }
        let step = if word == "<" || word == ">" || word == ">>" { 2 } else { 1 };
        match operator {
            "<" => command.input = Some(file),
            ">" => command.output = Some((file, false)),
            _ => command.output = Some((file, true)),
        }
        index += step;
    }
    if command.count == 0 {
        return Err("the line has no command");
    }
    Ok(command)
}

/// The descriptors that a redirection replaced, so they can be put back.
struct Saved {
    input: Option<u64>,
    output: Option<u64>,
}

fn redirect(command: &Command<'_>) -> Result<Saved, u64> {
    let mut saved = Saved { input: None, output: None };
    if let Some(file) = command.input {
        let path = normalize(file)?;
        let fd = userland::open(path.as_str(), flags::READ)?;
        let saved_fd = userland::dup(STDIN)?;
        if let Err(error) = userland::dup2(fd, STDIN) {
            let _ = userland::close(saved_fd);
            let _ = userland::close(fd);
            return Err(error);
        }
        let _ = userland::close(fd);
        saved.input = Some(saved_fd);
    }
    if let Some((file, append)) = command.output {
        let path = normalize(file)?;
        let mode = flags::WRITE | flags::CREATE
            | if append { flags::APPEND } else { flags::TRUNCATE };
        let fd = match userland::open(path.as_str(), mode) {
            Ok(fd) => fd,
            Err(error) => {
                restore(&saved);
                return Err(error);
            }
        };
        let saved_fd = match userland::dup(STDOUT) {
            Ok(fd) => fd,
            Err(error) => {
                let _ = userland::close(fd);
                restore(&saved);
                return Err(error);
            }
        };
        if let Err(error) = userland::dup2(fd, STDOUT) {
            let _ = userland::close(saved_fd);
            let _ = userland::close(fd);
            restore(&saved);
            return Err(error);
        }
        let _ = userland::close(fd);
        saved.output = Some(saved_fd);
    }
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

fn run_line(text: &str) -> Action {
    let text = text.trim();
    if text.is_empty() || text.starts_with('#') {
        return Action::Continue;
    }
    let (list, count) = words(text);
    let command = match parse(&list, count) {
        Ok(command) => command,
        Err(message) => {
            eprintln!("sh: {}", message);
            return Action::Continue;
        }
    };
    let saved = match redirect(&command) {
        Ok(saved) => saved,
        Err(error) => {
            eprintln!("sh: {}: {}", command.input.or(command.output.map(|(file, _)| file)).unwrap_or("?"), errno::text(error));
            return Action::Continue;
        }
    };
    let action = run_command(&command);
    restore(&saved);
    action
}

fn run_command(command: &Command<'_>) -> Action {
    let arguments: [&str; MAX_WORDS] = {
        let mut copy = [""; MAX_WORDS];
        let mut index = 0;
        while index < command.count {
            copy[index] = command.words[index];
            index += 1;
        }
        copy
    };
    let args = &arguments[1..command.count];
    let name = unquote(command.words[0]);
    match name.as_str() {
        "help" => {
            print!("{}", HELP);
            Action::Continue
        }
        "pwd" => {
            println!("{}", cwd());
            Action::Continue
        }
        "cd" => {
            let target = args.first().map(|word| unquote(word)).unwrap_or_else(|| PathText::from("/"));
            match set_cwd(target.as_str()) {
                Ok(()) => Action::Continue,
                Err(error) => {
                    eprintln!("sh: cd: {}: {}", target.as_str(), errno::text(error));
                    Action::Continue
                }
            }
        }
        "exit" => {
            let code = args.first().and_then(|word| word.parse::<i32>().ok()).unwrap_or(0);
            Action::Exit(code)
        }
        "echo" => {
            let mut out = Out { fd: userland::STDOUT };
            use core::fmt::Write;
            let newline = args.first() != Some(&"-n");
            let start = if newline { 0 } else { 1 };
            for (index, word) in args[start..].iter().enumerate() {
                if index > 0 {
                    let _ = out.write_str(" ");
                }
                let _ = out.write_str(unquote(word).as_str());
            }
            if newline {
                let _ = out.write_str("\n");
            }
            Action::Continue
        }
        "clear" => {
            print!("\x1b[2J\x1b[H");
            Action::Continue
        }
        "true" => Action::Continue,
        "false" => {
            println!("exit status: 1");
            Action::Continue
        }
        "mem" => {
            match userland::memory_info() {
                Ok(info) => println!(
                    "memory: {} frames total, {} used, {} free",
                    info.total, info.used, info.free
                ),
                Err(error) => eprintln!("sh: mem: {}", errno::text(error)),
            }
            Action::Continue
        }
        "sync" => {
            match userland::sync() {
                Ok(()) => Action::Continue,
                Err(error) => {
                    eprintln!("sh: sync: {}", errno::text(error));
                    Action::Continue
                }
            }
        }
        "shutdown" => {
            let _ = userland::shutdown();
            Action::Exit(0)
        }
        "reboot" => {
            let _ = userland::reboot();
            Action::Exit(0)
        }
        _ => {
            // A program of the filesystem. The kernel starts it and the
            // shell waits for it.
            let path = match resolve_program(name.as_str()) {
                Some(path) => path,
                None => {
                    eprintln!("sh: {}: command not found", name.as_str());
                    return Action::Continue;
                }
            };
            let arguments = join(args);
            match userland::run(path.as_str(), arguments.as_str()) {
                Ok(code) => println!("exit status: {}", code),
                Err(error) => eprintln!("sh: {}: {}", name.as_str(), errno::text(error)),
            }
            Action::Continue
        }
    }
}

fn join(words: &[&str]) -> PathText {
    let mut text = PathText::empty();
    let mut first = true;
    for word in words {
        if !first {
            text.push(" ");
        }
        text.push(unquote(word).as_str());
        first = false;
    }
    text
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
