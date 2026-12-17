# Phase 10: native command-line utilities

This document records what Phase 10 added to the Elvaris native userland,
which tests prove it, and what is still missing. The contract of every
command (syntax, arguments, output, exit codes, error messages,
permissions, limits) is in `docs/native-commands.md`; the userland overview
is in `docs/userland.md`; the syscalls used are in `docs/native-abi.md`.

## 10.1 The utility list

The shell exposes 30 names. Twelve are built-ins of the shell (`help`,
`pwd`, `cd`, `echo`, `mem`, `sync`, `clear`, `true`, `false`, `exit`,
`shutdown`, `reboot`); eighteen are external programs in `/bin` (`ls`,
`cat`, `mkdir`, `rm`, `touch`, `cp`, `mv`, `chmod`, `chown`, `ps`, `kill`,
`dmesg`, `mount`, `umount`, `mkfs`, `runas`, `hello`, and `sh`). Every name is covered in the
compatibility table of `docs/native-commands.md` with its syntax, accepted
arguments, output format, exit codes, error messages, permission
requirements, resource limits, behavior on missing paths and behavior on
invalid arguments.

## 10.2 What was implemented

| Area | Change |
| --- | --- |
| Parser | New `Kernel/src/shell.rs` (shared with the userland by `#[path]`): quotes, backslash, `;`, `<`, `>`, `>>`, `$?`, and the bounds 4 commands, 32 words, 255 bytes per word, 256 bytes of line, 1024-byte arena. Host tests `shell::tests` (25). |
| Argument parsers | New `Kernel/src/commands.rs` (shared): `parse_number`, `parse_octal`, `parse_mode`, `parse_owner`, `parse_exit_code`, `parent_path`, `expect_count`, `expect_at_most`, `parse_remove`, `parse_mkdir`, `parse_ls`, `parse_dmesg`, `Names` (16 names). Host tests `commands::tests` (12). |
| Console | `Kernel/src/console.rs`: a line that is longer than the buffer is discarded as a whole (the overflow characters are not echoed, a backspace can undo the discarded characters); `read_line_from` returns `buffer.len() + 1` for a discarded line. Host tests `console::tests` (9). |
| `read` | The text of the syscall says that the console returns `length + 1` for a discarded line. |
| New syscall 41 | `spawn_stdio(path, path_len, args, args_len, record)` with `R8` pointing at a 24-byte record of three little-endian `u64` (`u64::MAX` = keep the console). The record is validated before anything happens; the parent's handles are duplicated in the filesystem before the child exists and the duplicates are closed if anything fails. `spawn` (38) is now the same code with the console. `abi.rs`: `SYS_SPAWN_STDIO = 41`, the assigned table lists 41 and the test `!is_assigned_syscall(42)` holds. |
| Shell | `userland/src/bin/sh.rs` rewritten: built-ins and programs, `;`, `$?`, `exit N`, redirection for built-ins (`dup2` and restore) and for programs (`spawn_stdio`), waiting with `wait_pid`, status reporting, bounded line/word/argument text. |
| Utilities | `ls` (`-l`), `cat` (no file = standard input), `mkdir` (`-p`), `rm` (`-f`, `-r`), `touch`, `cp`, `mv`, `chmod`, `chown`, `ps`, `kill`, `dmesg` (`-n`), `mount`, `umount`, `mkfs`, `runas`: all use the shared parsers, report usage and misuse with status 2, and continue after a failed argument. |
| Library | `userland/src/lib.rs`: `spawn_stdio`, `KEEP_CONSOLE`, `SPAWN_STDIO = 41`, `pub mod shell`, `pub mod commands`, `parse_number` and `parse_octal` re-exported from `commands`. |

Every program uses the native ABI and the filesystem calls; no command has
a private path into the kernel.

## 10.3 Shell integration

| Requirement | Where |
| --- | --- |
| built-ins | `is_builtin`, `execute` in `userland/src/bin/sh.rs` |
| external commands, arguments | `run_program` (path with `/` or `/bin/name`), `join` of the arguments (at most 256 bytes) |
| sequential commands | `shell::split` and `parse` per segment: `;` is lazy, so `$?` sees the previous command's status |
| redirection `>`, `>>`, `<` | `open_file` + `spawn_stdio` (programs), `dup2` and restore (built-ins) |
| exit-status reporting | `exit status: N` for a program; `$?` for the previous command |
| unknown-command errors | `sh: name: command not found`, status 127 |
| child waiting | `wait_pid`; the kernel reaps the child exactly once |
| failure without corruption | the status is kept and the loop continues after every failure; QEMU tests check the shell runs the next command |
| bounded command line, argument count, argument length | the console (256-byte line), `MAX_COMMANDS = 4`, `MAX_WORDS = 32`, `MAX_WORD = 255`, `join` (256-byte argument text) |

The tests assert short semantic markers (for example `one\r\ntwo\r\n`,
`sh: /nope/x: no such file or directory`, `exit status: 2`) because the
serial output interleaves the kernel's diagnostics with the output of the
programs.

## 10.4 Tests

### Host tests

| Suite | Tests |
| --- | --- |
| `shell::tests` (in `Kernel/src/shell.rs`) | 25: words, quotes, backslash, `$?`, redirection forms, `;` splitting, bounds and errors |
| `commands::tests` (in `Kernel/src/commands.rs`) | 12: number, octal, mode, owner, exit code, counts, name limits, option parsing |
| `console::tests` (in `Kernel/src/console.rs`) | 9: line reader, backspace, overlong line discarded |
| `abi::tests` | the assigned syscall table (including 41) |

### QEMU tests (`Kernel/tests/userland.rs`, one boot per test, about 20 seconds each)

| Test | What it proves |
| --- | --- |
| `the_shell_runs_sequential_commands_and_reports_the_previous_status` | `echo one; echo two; false; echo status $?` prints `status 1`; `nosuchcommand; echo $?` prints 127; a program reports its status; baselines restored |
| `redirection_writes_appends_and_reads_files` | `>` truncates, `>>` appends, `<` reads (`cat < /tmp/a`), a failed input redirection prints `cat: /nope: no such file or directory` with status 1, a failed output redirection of a built-in prints `sh: /nope/x: no such file or directory` and `echo $?` prints 1, the empty file created by `cat /nope > /tmp/b` reads as nothing with status 0 |
| `each_utility_launches_and_returns_its_exit_status` | `ls`, `ps`, `mem`, `dmesg -n 100`, `pwd`, `true`, `false`, `cat`, `cp`, `mv`, `chmod`, `touch`, `rm`, `mkdir` run and return their status; at least 15 children are reaped exactly once; the resource baselines are restored |
| `the_shell_reports_misuse_with_status_2` | usage and unknown-option and bad-value messages for `mkdir`, `rm`, `chmod`, `chown`, `cp`, `mv`, `dmesg`, `mount`, `umount`, `mkfs`, `ls`, `cat`; at least 11 commands end with status 2, one with status 1; the shell runs the next command |
| `a_long_line_and_too_many_words_are_rejected_without_running_anything` | a 300-byte line is discarded; 40 words are rejected; an unclosed quote is rejected; only `ls /nope2` starts a program |
| `permissions_are_enforced_and_directories_are_checked` | `cat` and a redirection of a mode-0 file fail with `permission denied`; `cat` of a directory fails with `is a directory`; the status is 1 and the shell continues |
| `Kernel/tests/storage.rs` | persistence of the filesystem on the data disk across a reboot (existing test) |

### Manual boots

Booted with `qemu-system-x86_64` (see `docs/development-environment.md`)
with the image of `cargo build -p os`: `echo one; echo two; false; echo
status $?` gives `status 1`; `echo hello > /tmp/a; cat /tmp/a`, `cat <
/tmp/a` and `echo more >> /tmp/a` work; `nosuchcommand; echo $?` gives 127;
33 and more words print `sh: a command has more than 32 words`; a 300-byte
line is discarded and the next line works; usage and option errors of
`mkdir`, `rm -x`, `chmod 9`, `chown x`, `cp a`, `dmesg x`, `mount a b`,
`mkfs x`, `ls -z` end with status 2.

## Defects found and fixed while testing Phase 10

1. **`dup` of a console descriptor replaced the next descriptor.** The
   kernel gave `dup(fd)` the descriptor `fd + 1` for console slots and
   overwrote whatever it held. In the shell this meant that after the
   first output redirection the saved console descriptor was `2` and the
   restore path closed the standard error; all later messages of the
   shell were lost. Fixed: `process::install_console_fd` gives the lowest
   free descriptor and never replaces an existing one. Manual boots show
   that `sh: /tmp/y: permission denied` is printed after a successful
   `>` redirection.
2. **`open` of a directory returned `invalid argument`.** The kernel
   mapped `FsError::IsADirectory` to `INVALID_ARGUMENT`, while the
   userland already had the code 13 (`IS_A_DIRECTORY`, text `is a
   directory`). Fixed: the mapping uses `error::IS_A_DIRECTORY`.
3. **`ls` printed the description inside the usage text** for an unknown
   option; fixed to `ls: unknown option`.
4. **`false` printed `exit status: 1`** although it is a built-in; removed.
5. The test harness read the prompt too early when the kernel wrote its
   `parent blocked in SYS_WAIT_STATUS` line after the prompt (fixed in the
   manual boot script, not in the tests).

## 10.5 Documentation

- `docs/native-commands.md` (new): the compatibility table, the contract
  of every command, the shell syntax, permissions, resource limits, the
  behavior on missing paths and invalid arguments, known limitations.
- `docs/userland.md`: the library and program list, the redirection
  contract, the command line, the error table, the test mapping and the
  limitations are updated for the new behavior.
- `docs/native-abi.md`: syscall 40 (`wait_status`) and 41
  (`spawn_stdio`), the console `dup` rule.
- The syscall table in `Kernel/src/user/syscall.rs` lists 41.

## Phase 10 exit gate

Commands (run from the workspace root, after `source` of the host
environment script that sets the x86-64 host target and the QEMU user
runner for the host tests):

```text
cargo test -p kernel --lib -- --test-threads=1
cargo test -p kernel --test user -- --test-threads=1
cargo test -p kernel --test userland -- --test-threads=1
cargo test -p kernel --test storage -- --test-threads=1
cargo test -p packages -- --test-threads=1
cargo test --workspace -- --test-threads=1
cargo build -p os
cargo build -p kernel --target x86_64-unknown-none --features bare
git diff --check
```

Results: recorded in the commit message and below.

| Step | Result |
| --- | --- |
| Kernel library | PASS: 407 passed, 0 failed; 71.49 s (targeted gate run) |
| Kernel user integration | PASS: 2 passed, 0 failed; 37.28 s (targeted gate run) |
| Kernel userland integration | PASS: 16 passed, 0 failed; 429.92 s (targeted gate run) |
| Kernel storage integration | PASS: 3 passed, 0 failed; 87.70 s (targeted gate run) |
| Packages | PASS: 18 passed, 0 failed; 1.13 s (targeted gate run) |
| Workspace | PASS: exit 0; kernel library 407, boot 1, heap 2, network 4, scheduler 3, security 5, storage 3, user 2, userland 16, packages 18; userland integration 485.59 s |
| `cargo build -p os` | PASS |
| `cargo build -p kernel --target x86_64-unknown-none --features bare` | PASS |
| `git diff --check` | PASS |

The workspace result is from the restarted run in `/tmp/workspace10-gate.log`.

## Known limitations of the userland after Phase 10

These are recorded in `docs/native-commands.md` (the full list) and in
`docs/userland.md`. In short: no pipes, background jobs, `&&` and `||`,
variables other than `$?`, globbing, history or here-documents; no
standard error redirection; one input and one output redirection per
command; `cat` without a redirection reads the console and does not end;
`exit N` with `N` not 0 makes init restart the session shell; timestamps
of files are not changed; no more than 256 bytes of argument text for one
program; 16 names per command for `mkdir`, `rm` and `ls`.

## Deferred to later phases

- Phase 11: the permission model of the filesystem (`Owner::System`
  matches every identity; files of `/etc` and `/bin` are writable by any
  user), the atomicity of `setuid`, the syscall boundary tests for the
  new calls.
- Phase 12: the repeated lifecycle and soak tests, failure injection, the
  persistence test file `Kernel/tests/persistence.rs`, the performance
  measurements.
