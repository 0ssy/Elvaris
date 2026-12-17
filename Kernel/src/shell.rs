//! The parser of the shell command line (Phase 10).
//!
//! This module is `core`-only and allocates nothing. The same file is
//! compiled into the kernel (where its host tests run as `shell::tests`) and
//! into the `sh` program of the userland (`#[path]` in `userland/src/lib.rs`),
//! so the parser the tests exercise is the parser the machine uses.
//!
//! # The grammar
//!
//! ```text
//! line     := command ( ';' command )* ';'?
//! command  := ( word | redirection )+
//! word     := characters, quotes and backslashes
//! redirection := ( '<' | '>' | '>>' ) file
//! ```
//!
//! - Words are separated by spaces and tabs. `;` separates commands.
//! - `'...'` keeps its text as it is; `"..."` keeps spaces but expands `$?`
//!   and accepts `\"` and `\\`; a backslash outside quotes takes the next
//!   character as it is.
//! - `$?` outside single quotes is replaced by the exit status of the
//!   previous command. No other expansion is supported: any other `$` is a
//!   literal character.
//! - `<`, `>`, `>>` are redirections even when they touch a word
//!   (`echo hi>/tmp/a`). The file is the rest of the word (`>/tmp/a`) or the
//!   next word (`> /tmp/a`). A second redirection of the same kind replaces
//!   the first one; there is no redirection of the standard error.
//! - Every bound is fixed: a line of at most [`MAX_LINE`] bytes, at most
//!   [`MAX_COMMANDS`] commands, at most [`MAX_WORDS`] words per command, and
//!   words of at most [`MAX_WORD`] bytes. A line that exceeds a bound is
//!   rejected as a whole; nothing of it is run.
//!
//! The parser never panics, and returns a [`ParseError`] for malformed input.

#![allow(dead_code)]

use core::fmt;

/// The longest line the shell reads.
pub const MAX_LINE: usize = 256;

/// The most words of one command, including the name of the command.
pub const MAX_WORDS: usize = 32;

/// The most commands on one line, separated by `;`.
pub const MAX_COMMANDS: usize = 4;

/// The most bytes of one word.
pub const MAX_WORD: usize = 255;

/// The exit status of a successful command.
pub const EXIT_SUCCESS: i32 = 0;

/// The exit status of a command that failed.
pub const EXIT_FAILURE: i32 = 1;

/// The exit status of a command that was used the wrong way.
pub const EXIT_USAGE: i32 = 2;

/// The exit status of a command that could not be executed.
pub const EXIT_CANNOT_EXECUTE: i32 = 126;

/// The exit status of a command that does not exist.
pub const EXIT_NOT_FOUND: i32 = 127;


/// The bytes the words of one line can take after unquoting and expanding
/// `$?`. A line of [`MAX_LINE`] bytes expands to at most a few hundred
/// bytes, so this bound is never reached by a line that fits.
pub const MAX_ARENA: usize = 1024;

/// A word: the position and the length of its text in the arena of the
/// [`Parsed`] line.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Word {
    start: u16,
    length: u16,
}

impl Word {
    pub const EMPTY: Word = Word { start: 0, length: 0 };
}

/// A redirection of the standard output (`>` or `>>`) or of the standard
/// input (`<`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Redirect {
    pub path: Word,
    /// `true` for `>>`, `false` for `>` and `<`.
    pub append: bool,
}

/// One command of a line.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Command {
    pub words: [Word; MAX_WORDS],
    pub count: usize,
    pub input: Option<Word>,
    pub output: Option<Redirect>,
}

impl Command {
    pub const EMPTY: Command = Command {
        words: [Word::EMPTY; MAX_WORDS],
        count: 0,
        input: None,
        output: None,
    };

    pub const fn new() -> Self {
        Self::EMPTY
    }

    pub fn words(&self) -> &[Word] {
        &self.words[..self.count]
    }

    pub fn has_content(&self) -> bool {
        self.count > 0 || self.input.is_some() || self.output.is_some()
    }
}

/// A parsed line: the arena of the words and up to [`MAX_COMMANDS`]
/// commands. It is small enough for the 8 KiB stack of a program.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Parsed {
    arena: [u8; MAX_ARENA],
    used: usize,
    commands: [Command; MAX_COMMANDS],
    count: usize,
}

impl Parsed {
    pub const fn new() -> Self {
        Parsed { arena: [0; MAX_ARENA], used: 0, commands: [Command::EMPTY; MAX_COMMANDS], count: 0 }
    }

    pub fn commands(&self) -> &[Command] {
        &self.commands[..self.count]
    }

    pub fn count(&self) -> usize {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// The text of a word.
    pub fn text(&self, word: Word) -> &str {
        let start = (word.start as usize).min(self.used);
        let end = (start + word.length as usize).min(self.used);
        core::str::from_utf8(&self.arena[start..end]).unwrap_or("")
    }

    /// The name of a command: its first word.
    pub fn name(&self, command: &Command) -> Option<&str> {
        command.words().first().map(|word| self.text(*word))
    }

    /// The words of a command without the name.
    pub fn arguments<'a>(&'a self, command: &'a Command) -> WordList<'a> {
        WordList { parsed: self, words: command.words().get(1..).unwrap_or(&[]) }
    }

    pub fn input(&self, command: &Command) -> Option<&str> {
        command.input.map(|word| self.text(word))
    }

    /// The file of the output redirection and whether it appends.
    pub fn output(&self, command: &Command) -> Option<(&str, bool)> {
        command.output.map(|redirect| (self.text(redirect.path), redirect.append))
    }

    fn push(&mut self, bytes: &[u8]) -> Result<Word, ParseError> {
        if self.used + bytes.len() > MAX_ARENA {
            return Err(ParseError::LineTooLong);
        }
        let start = self.used;
        self.arena[start..start + bytes.len()].copy_from_slice(bytes);
        self.used += bytes.len();
        Ok(Word { start: start as u16, length: bytes.len() as u16 })
    }

    fn push_byte(&mut self, word: &mut Builder, byte: u8) -> Result<(), ParseError> {
        if word.length as usize == MAX_WORD {
            return Err(ParseError::WordTooLong);
        }
        self.push(&[byte])?;
        word.length += 1;
        Ok(())
    }

    fn push_status(&mut self, word: &mut Builder, status: i32) -> Result<(), ParseError> {
        let mut digits = [0u8; 12];
        let mut length = 0;
        let mut value = status.unsigned_abs();
        loop {
            digits[length] = b'0' + (value % 10) as u8;
            length += 1;
            value /= 10;
            if value == 0 {
                break;
            }
        }
        if status < 0 {
            self.push_byte(word, b'-')?;
        }
        while length > 0 {
            length -= 1;
            self.push_byte(word, digits[length])?;
        }
        Ok(())
    }
}

impl fmt::Debug for Parsed {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Parsed { commands: [")?;
        for (index, command) in self.commands().iter().enumerate() {
            if index > 0 {
                formatter.write_str(", ")?;
            }
            formatter.write_str("Command { words: [")?;
            for (position, word) in command.words().iter().enumerate() {
                if position > 0 {
                    formatter.write_str(", ")?;
                }
                fmt::Debug::fmt(self.text(*word), formatter)?;
            }
            formatter.write_str("]")?;
            if let Some(word) = command.input {
                write!(formatter, ", input: {:?}", self.text(word))?;
            }
            if let Some(redirect) = command.output {
                write!(formatter, ", output: ({:?}, {})", self.text(redirect.path), redirect.append)?;
            }
            formatter.write_str(" }")?;
        }
        formatter.write_str("] }")
    }
}

/// The words of a command without the name, as text.
pub struct WordList<'a> {
    parsed: &'a Parsed,
    words: &'a [Word],
}

impl<'a> Iterator for WordList<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<Self::Item> {
        let (first, rest) = self.words.split_first()?;
        self.words = rest;
        Some(self.parsed.text(*first))
    }
}

/// The word that is being built: where it starts and how long it is.
#[derive(Clone, Copy)]
struct Builder {
    start: u16,
    length: u16,
}

/// Why a line was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseError {
    /// The line, or the text it expands to, is longer than the bounds allow.
    LineTooLong,
    /// A quote is not closed.
    UnterminatedQuote,
    /// A word is longer than [`MAX_WORD`] bytes.
    WordTooLong,
    /// A command has more than [`MAX_WORDS`] words.
    TooManyWords,
    /// The line has more than [`MAX_COMMANDS`] commands.
    TooManyCommands,
    /// A redirection has no file.
    MissingRedirectionFile,
    /// Two `;` without a command between them, or a `;` at the start.
    EmptyCommand,
}

impl ParseError {
    pub const fn description(self) -> &'static str {
        match self {
            ParseError::LineTooLong => "the line is longer than 256 bytes, or expands to more than 1024 bytes",
            ParseError::UnterminatedQuote => "the quote is not closed",
            ParseError::WordTooLong => "a word is longer than 255 bytes",
            ParseError::TooManyWords => "a command has more than 32 words",
            ParseError::TooManyCommands => "the line has more than 4 commands",
            ParseError::MissingRedirectionFile => "the redirection has no file",
            ParseError::EmptyCommand => "the line has an empty command",
        }
    }
}

impl fmt::Display for ParseError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.description())
    }
}

/// Parse one line. `last_status` is the exit status that `$?` expands to.
///
/// An empty line, or a line of spaces, gives a line with no command.
/// The commands of a line, as the text between the `;` that are outside
/// quotes. The text is not unquoted: [`parse`] is called on each segment
/// when the command runs, so `$?` expands to the status of the command
/// that ran before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Segments<'a> {
    segments: [&'a str; MAX_COMMANDS],
    count: usize,
}

impl<'a> Segments<'a> {
    pub const fn empty() -> Self {
        Segments { segments: [""; MAX_COMMANDS], count: 0 }
    }

    pub fn as_slice(&self) -> &[&'a str] {
        &self.segments[..self.count]
    }

    pub fn len(&self) -> usize {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }
}

/// Split a line at the `;` that are outside quotes. A trailing `;` adds no
/// segment; `;;` or a leading `;` is an empty command.
pub fn split(text: &str) -> Result<Segments<'_>, ParseError> {
    if text.len() > MAX_LINE {
        return Err(ParseError::LineTooLong);
    }
    let bytes = text.as_bytes();
    let mut segments = Segments::empty();
    let mut start = 0;
    let mut index = 0;
    let mut quote: Option<u8> = None;
    while index < bytes.len() {
        let byte = bytes[index];
        match quote {
            Some(open) => {
                if open == b'"' && byte == b'\\' {
                    index += 2;
                    continue;
                }
                if byte == open {
                    quote = None;
                }
                index += 1;
            }
            None => match byte {
                b'\'' | b'"' => {
                    quote = Some(byte);
                    index += 1;
                }
                b'\\' => index += 2,
                b';' => {
                    let segment = text[start..index].trim_matches(|c| c == ' ' || c == '\t');
                    if segment.is_empty() {
                        return Err(ParseError::EmptyCommand);
                    }
                    if segments.count == MAX_COMMANDS {
                        return Err(ParseError::TooManyCommands);
                    }
                    segments.segments[segments.count] = segment;
                    segments.count += 1;
                    start = index + 1;
                    index += 1;
                }
                _ => index += 1,
            },
        }
    }
    if quote.is_some() {
        return Err(ParseError::UnterminatedQuote);
    }
    let segment = text[start.min(text.len())..].trim_matches(|c| c == ' ' || c == '\t');
    if !segment.is_empty() {
        if segments.count == MAX_COMMANDS {
            return Err(ParseError::TooManyCommands);
        }
        segments.segments[segments.count] = segment;
        segments.count += 1;
    }
    Ok(segments)
}

#[allow(unused_assignments)]
pub fn parse(text: &str, last_status: i32) -> Result<Parsed, ParseError> {
    if text.len() > MAX_LINE {
        return Err(ParseError::LineTooLong);
    }
    let bytes = text.as_bytes();
    let mut parsed = Parsed::new();
    let mut command = Command::new();
    let mut word = Builder { start: parsed.used as u16, length: 0 };
    let mut in_word = false;
    // The redirection that waits for its file: (input, append).
    let mut pending: Option<(bool, bool)> = None;
    let mut index = 0;

    macro_rules! push_byte {
        ($byte:expr) => {
            parsed.push_byte(&mut word, $byte)?;
        };
    }
    macro_rules! finish_word {
        () => {
            if in_word {
                in_word = false;
                let done = Word { start: word.start, length: word.length };
                if let Some((input, append)) = pending.take() {
                    set_redirect(&mut command, input, append, done, &parsed)?;
                } else {
                    if command.count == MAX_WORDS {
                        return Err(ParseError::TooManyWords);
                    }
                    command.words[command.count] = done;
                    command.count += 1;
                }
                word = Builder { start: parsed.used as u16, length: 0 };
            }
        };
    }

    while index < bytes.len() {
        match bytes[index] {
            b' ' | b'\t' => {
                finish_word!();
                index += 1;
            }
            b';' => {
                finish_word!();
                if pending.is_some() {
                    return Err(ParseError::MissingRedirectionFile);
                }
                if !command.has_content() {
                    return Err(ParseError::EmptyCommand);
                }
                push_command(&mut parsed, &mut command)?;
                word = Builder { start: parsed.used as u16, length: 0 };
                index += 1;
            }
            b'\'' => {
                index += 1;
                let start = index;
                while index < bytes.len() && bytes[index] != b'\'' {
                    index += 1;
                }
                if index == bytes.len() {
                    return Err(ParseError::UnterminatedQuote);
                }
                for &byte in &bytes[start..index] {
                    push_byte!(byte);
                }
                in_word = true;
                index += 1;
            }
            b'"' => {
                index += 1;
                loop {
                    if index >= bytes.len() {
                        return Err(ParseError::UnterminatedQuote);
                    }
                    match bytes[index] {
                        b'"' => break,
                        b'\\' if index + 1 < bytes.len()
                            && (bytes[index + 1] == b'"' || bytes[index + 1] == b'\\') =>
                        {
                            push_byte!(bytes[index + 1]);
                            index += 2;
                        }
                        b'$' if index + 1 < bytes.len() && bytes[index + 1] == b'?' => {
                            parsed.push_status(&mut word, last_status)?;
                            index += 2;
                        }
                        other => {
                            push_byte!(other);
                            index += 1;
                        }
                    }
                }
                in_word = true;
                index += 1;
            }
            b'\\' => {
                if index + 1 < bytes.len() {
                    push_byte!(bytes[index + 1]);
                    index += 2;
                } else {
                    push_byte!(b'\\');
                    index += 1;
                }
                in_word = true;
            }
            b'$' if bytes.get(index + 1) == Some(&b'?') => {
                parsed.push_status(&mut word, last_status)?;
                in_word = true;
                index += 2;
            }
            b'<' | b'>' => {
                finish_word!();
                let input = bytes[index] == b'<';
                let append = !input && bytes.get(index + 1) == Some(&b'>');
                index += if append { 2 } else { 1 };
                let mut file = Builder { start: parsed.used as u16, length: 0 };
                let mut attached = false;
                while index < bytes.len() && !is_delimiter(bytes[index]) {
                    let byte = bytes[index];
                    parsed.push_byte(&mut file, byte)?;
                    attached = true;
                    index += 1;
                }
                if attached {
                    let done = Word { start: file.start, length: file.length };
                    set_redirect(&mut command, input, append, done, &parsed)?;
                } else {
                    pending = Some((input, append));
                }
            }
            other => {
                push_byte!(other);
                in_word = true;
                index += 1;
            }
        }
    }

    finish_word!();
    if pending.is_some() {
        return Err(ParseError::MissingRedirectionFile);
    }
    if command.has_content() {
        push_command(&mut parsed, &mut command)?;
    }
    Ok(parsed)
}

fn is_delimiter(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b';' | b'<' | b'>')
}

fn set_redirect(
    command: &mut Command,
    input: bool,
    append: bool,
    path: Word,
    parsed: &Parsed,
) -> Result<(), ParseError> {
    if parsed.text(path).is_empty() {
        return Err(ParseError::MissingRedirectionFile);
    }
    if input {
        command.input = Some(path);
    } else {
        command.output = Some(Redirect { path, append });
    }
    Ok(())
}

fn push_command(parsed: &mut Parsed, command: &mut Command) -> Result<(), ParseError> {
    if parsed.count == MAX_COMMANDS {
        return Err(ParseError::TooManyCommands);
    }
    parsed.commands[parsed.count] = *command;
    parsed.count += 1;
    *command = Command::new();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(parsed: &Parsed, index: usize) -> Vec<&str> {
        let command = &parsed.commands()[index];
        command.words().iter().map(|word| parsed.text(*word)).collect()
    }

    fn args(parsed: &Parsed, index: usize) -> Vec<&str> {
        parsed.arguments(&parsed.commands()[index]).collect()
    }

    #[test]
    fn an_empty_line_has_no_command() {
        assert_eq!(parse("", 0), Ok(Parsed::new()));
        assert_eq!(parse("   \t ", 0), Ok(Parsed::new()));
    }

    #[test]
    fn one_word_is_one_command() {
        let parsed = parse("hello", 0).unwrap();
        assert_eq!(parsed.count(), 1);
        assert_eq!(words(&parsed, 0), ["hello"]);
        assert_eq!(parsed.name(&parsed.commands()[0]), Some("hello"));
    }

    #[test]
    fn several_words_are_separated_by_spaces_and_tabs() {
        let parsed = parse("echo\thello  world\t!", 0).unwrap();
        assert_eq!(words(&parsed, 0), ["echo", "hello", "world", "!"]);
        assert_eq!(args(&parsed, 0), ["hello", "world", "!"]);
    }

    #[test]
    fn quotes_keep_spaces() {
        let parsed = parse("echo 'a b' \"c d\" e\\ f", 0).unwrap();
        assert_eq!(words(&parsed, 0), ["echo", "a b", "c d", "e f"]);
    }

    #[test]
    fn an_empty_quoted_word_is_kept() {
        let parsed = parse("echo '' \"\"", 0).unwrap();
        assert_eq!(words(&parsed, 0), ["echo", "", ""]);
    }

    #[test]
    fn an_unclosed_quote_is_rejected() {
        assert_eq!(parse("echo 'abc", 0), Err(ParseError::UnterminatedQuote));
        assert_eq!(parse("echo \"abc", 0), Err(ParseError::UnterminatedQuote));
    }

    #[test]
    fn a_trailing_backslash_is_literal() {
        let parsed = parse("echo a\\", 0).unwrap();
        assert_eq!(words(&parsed, 0), ["echo", "a\\"]);
    }

    #[test]
    fn a_word_of_256_bytes_is_rejected() {
        let long = "x".repeat(MAX_WORD + 1);
        assert_eq!(parse(&long, 0), Err(ParseError::WordTooLong));
        let ok = "x".repeat(MAX_WORD);
        assert!(parse(&ok, 0).is_ok());
    }

    #[test]
    fn a_command_of_33_words_is_rejected() {
        let text = vec!["a"; MAX_WORDS + 1].join(" ");
        assert_eq!(parse(&text, 0), Err(ParseError::TooManyWords));
        let text = vec!["a"; MAX_WORDS].join(" ");
        assert_eq!(parse(&text, 0).unwrap().commands()[0].count, MAX_WORDS);
    }

    #[test]
    fn a_line_of_257_bytes_is_rejected() {
        let text = "a".repeat(MAX_LINE + 1);
        assert_eq!(parse(&text, 0), Err(ParseError::LineTooLong));
        let text = format!("{} ", "a".repeat(MAX_LINE - 1));
        assert_eq!(text.len(), MAX_LINE);
        assert!(parse(&text, 0).is_ok());
    }

    #[test]
    fn semicolons_separate_commands() {
        let parsed = parse("echo a; pwd;echo b", 0).unwrap();
        assert_eq!(parsed.count(), 3);
        assert_eq!(words(&parsed, 0), ["echo", "a"]);
        assert_eq!(words(&parsed, 1), ["pwd"]);
        assert_eq!(words(&parsed, 2), ["echo", "b"]);
    }

    #[test]
    fn an_empty_command_is_rejected() {
        assert_eq!(parse("echo a;;echo b", 0), Err(ParseError::EmptyCommand));
        assert_eq!(parse("; echo a", 0), Err(ParseError::EmptyCommand));
        // A trailing `;` is allowed and adds no command.
        assert_eq!(parse("echo a;", 0).unwrap().count(), 1);
        assert_eq!(parse("echo a; pwd;", 0).unwrap().count(), 2);
    }

    #[test]
    fn a_quoted_semicolon_is_not_a_separator() {
        let parsed = parse("echo 'a;b'", 0).unwrap();
        assert_eq!(parsed.count(), 1);
        assert_eq!(words(&parsed, 0), ["echo", "a;b"]);
    }

    #[test]
    fn a_line_of_5_commands_is_rejected() {
        let text = vec!["true"; MAX_COMMANDS + 1].join(";");
        assert_eq!(parse(&text, 0), Err(ParseError::TooManyCommands));
        let text = vec!["true"; MAX_COMMANDS].join(";");
        assert_eq!(parse(&text, 0).unwrap().count(), MAX_COMMANDS);
    }

    #[test]
    fn redirections_are_parsed() {
        let parsed = parse("echo hi > /tmp/a; cat >> /tmp/a; cat < /tmp/a", 0).unwrap();
        assert_eq!(words(&parsed, 0), ["echo", "hi"]);
        assert_eq!(parsed.output(&parsed.commands()[0]), Some(("/tmp/a", false)));
        assert_eq!(parsed.output(&parsed.commands()[1]), Some(("/tmp/a", true)));
        assert_eq!(parsed.input(&parsed.commands()[2]), Some("/tmp/a"));
        assert_eq!(parsed.output(&parsed.commands()[2]), None);
    }

    #[test]
    fn a_redirection_can_touch_its_file_or_a_word() {
        let parsed = parse("echo hi>/tmp/a", 0).unwrap();
        assert_eq!(words(&parsed, 0), ["echo", "hi"]);
        assert_eq!(parsed.output(&parsed.commands()[0]), Some(("/tmp/a", false)));

        let parsed = parse("echo a>>/tmp/a", 0).unwrap();
        assert_eq!(parsed.output(&parsed.commands()[0]), Some(("/tmp/a", true)));

        let parsed = parse("> /tmp/a echo hi", 0).unwrap();
        assert_eq!(words(&parsed, 0), ["echo", "hi"]);
        assert_eq!(parsed.output(&parsed.commands()[0]), Some(("/tmp/a", false)));
    }

    #[test]
    fn a_redirection_without_a_file_is_rejected() {
        assert_eq!(parse("echo hi >", 0), Err(ParseError::MissingRedirectionFile));
        assert_eq!(parse("echo hi > ", 0), Err(ParseError::MissingRedirectionFile));
        assert_eq!(parse("echo hi > ;", 0), Err(ParseError::MissingRedirectionFile));
        assert_eq!(parse("cat <", 0), Err(ParseError::MissingRedirectionFile));
        assert_eq!(parse("echo > \"\"", 0), Err(ParseError::MissingRedirectionFile));
    }

    #[test]
    fn the_last_redirection_of_a_kind_wins() {
        let parsed = parse("echo hi > /tmp/a > /tmp/b", 0).unwrap();
        assert_eq!(parsed.output(&parsed.commands()[0]), Some(("/tmp/b", false)));
        assert_eq!(words(&parsed, 0), ["echo", "hi"]);
    }

    #[test]
    fn the_status_of_the_previous_command_expands() {
        let parsed = parse("echo $?", 7).unwrap();
        assert_eq!(words(&parsed, 0), ["echo", "7"]);

        let parsed = parse("echo a$?b", -14).unwrap();
        assert_eq!(words(&parsed, 0), ["echo", "a-14b"]);

        let parsed = parse("echo \"status $?\"", 127).unwrap();
        assert_eq!(words(&parsed, 0), ["echo", "status 127"]);

        let parsed = parse("echo '$?'", 7).unwrap();
        assert_eq!(words(&parsed, 0), ["echo", "$?"]);

        let parsed = parse("echo $$x", 7).unwrap();
        assert_eq!(words(&parsed, 0), ["echo", "$$x"]);
    }

    #[test]
    fn the_words_stay_inside_the_arena() {
        // The longest expansion of `$?` in one command still fits the arena.
        let text = "$? ".repeat(MAX_WORDS);
        let text = text.trim_end();
        assert!(text.len() <= MAX_LINE);
        let parsed = parse(text, -2147483647).unwrap();
        assert_eq!(parsed.count(), 1);
        for word in parsed.commands()[0].words() {
            assert_eq!(parsed.text(*word), "-2147483647");
        }
    }

    #[test]
    fn arbitrary_bytes_never_panic_the_parser() {
        let alphabet = b" ;<>'\"\\$?ab/\t\n#";
        let mut state = 0x2545_f491_4f6c_dd1du64;
        for _ in 0..500 {
            let mut text = String::new();
            for _ in 0..(state % 64) {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                let byte = alphabet[((state >> 33) as usize) % alphabet.len()];
                text.push(byte as char);
            }
            let _ = parse(&text, (state % 300) as i32 - 20);
        }
    }

    #[test]
    fn the_parsed_line_is_small() {
        // The shell keeps it on its 8 KiB stack.
        assert!(core::mem::size_of::<Parsed>() <= 1792, "{}", core::mem::size_of::<Parsed>());
    }

    #[test]
    fn every_error_has_a_description() {
        for error in [
            ParseError::LineTooLong,
            ParseError::UnterminatedQuote,
            ParseError::WordTooLong,
            ParseError::TooManyWords,
            ParseError::TooManyCommands,
            ParseError::MissingRedirectionFile,
            ParseError::EmptyCommand,
        ] {
            assert!(!error.description().is_empty());
            assert_eq!(format!("{error}"), error.description());
        }
    }

    #[test]
    fn a_line_is_split_at_the_semicolons_outside_quotes() {
        let segments = split("echo a; pwd;echo 'b;c'").unwrap();
        assert_eq!(segments.as_slice(), ["echo a", "pwd", "echo 'b;c'"]);
        assert_eq!(split("echo a;").unwrap().as_slice(), ["echo a"]);
        assert!(split("").unwrap().is_empty());
        assert!(split("   ").unwrap().is_empty());
        assert_eq!(split("echo \\;"), Ok(Segments { segments: ["echo \\;", "", "", ""], count: 1 }));
        assert_eq!(split(";;"), Err(ParseError::EmptyCommand));
        assert_eq!(split("; a"), Err(ParseError::EmptyCommand));
        assert_eq!(split("a;b;c;d;e"), Err(ParseError::TooManyCommands));
        assert_eq!(split("echo 'a"), Err(ParseError::UnterminatedQuote));
        assert_eq!(split(&"a".repeat(MAX_LINE + 1)), Err(ParseError::LineTooLong));
    }

    #[test]
    fn the_status_expands_when_each_command_runs() {
        let segments = split("false; echo $?").unwrap();
        let mut status = 0;
        for segment in segments.as_slice() {
            let parsed = parse(segment, status).unwrap();
            let name = parsed.name(&parsed.commands()[0]).unwrap();
            if name == "false" {
                status = 1;
            } else {
                assert_eq!(args(&parsed, 0), ["1"], "the second command sees the new status");
                status = 0;
            }
        }
    }
}
