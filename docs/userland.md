# The userland: init, shell and utilities (Phases 8 to 10)

## Purpose

This document describes the programs of Elvaris that run in user mode, how
they are built, what each of them does, and the conventions they follow.
It is written for anyone who adds a program or reads one.

## Scope

- The `userland` crate: `no_std` programs linked into the user window of
  the kernel and installed into the filesystem at boot.
- The library `userland::lib` (system call wrappers and helpers).
- The programs: `init`, `sh`, `echo`, `pwd`, `ls`, `cat`, `mkdir`, `rm`,
  `touch`, `cp`, `mv`, `ps`, `kill`, `mount`, `umount`, `mkfs`, `dmesg`,
  `chmod`, `chown`, `runas`, `hello`, `true`, `false`.
- Conventions: exit status, standard output and error, argument parsing.

## Non-goals

- A dynamic linker, a package manager for programs, a C library.
- Pipes, job control, signals.
- A text editor, a scripting language beyond the shell of `sh`.

## Invariants

1. A program uses the system calls of `docs/native-abi.md` only. It cannot
   call into the kernel in any other way, and it cannot reach the memory
   of another program.
2. Every program fits into the user window: 64 KiB of code, 16 KiB of
   data, 8 KiB of stack, 8 KiB of argument pages. The build fails when a
   program does not fit (`Kernel/build.rs`).
3. A program is a flat payload that starts with its entry point. The
   kernel installs it into the filesystem as `/init` or `/bin/<name>`.
4. A program that ends returns an exit status: 0 for success, 1 for a
   failure of the operation, 2 for a misuse of the command.
5. Errors go to the standard error (descriptor 2), normal output to the
   standard output (descriptor 1).
6. A program never reads the console except the shell and a program that
   the shell started on purpose.

## Data contract

### The library

`userland/src/lib.rs` holds the system call wrappers (`open`, `read`,
`write`, `close`, `seek`, `getdents`, `stat`, `spawn`, `spawn_stdio`,
`wait`, `wait_pid`, `wait_status`, `exit`, `dup`, `dup2`, `mkdir`,
`unlink`, `rmdir`, `rename`, `chmod`, `kill`, `dmesg`, `mount`, `umount`,
`sync`, `mkfs`, `setuid`, ...), the `println!` and `eprintln!` macros and
the `errno` module with the text of every error.

Two modules are shared with the kernel: `userland::shell`
(`Kernel/src/shell.rs`, the parser of the command line: quotes, `;`,
redirection, `$?` and the bounds) and `userland::commands`
(`Kernel/src/commands.rs`, the argument parsers of the utilities). Both
are tested on the host (`shell::tests`, `commands::tests`).

### The programs

| Program | Path | What it does | Exit status |
|---------|------|--------------|-------------|
| `init` | `/init` | the service supervisor: reads `/etc/services`, starts the services in order, restarts them by policy, reports terminal failures (see `docs/phase9-service-lifecycle.md`) | 0, or 1 when a service failed or the manifest is invalid |
| `sh` | `/bin/sh` | the shell: built-ins, programs, sequential commands, redirection, `$?` | 0, or the status of the last command; `exit N` ends it with `N` |
| `ls` | `/bin/ls` | lists a directory; directories end with `/` | 0, 1 when a path is missing |
| `cat` | `/bin/cat` | copies files to the standard output | 0, 1 when a file is missing |
| `mkdir` | `/bin/mkdir` | creates a directory | 0, 1 |
| `rm` | `/bin/rm` | removes a file or an empty directory | 0, 1 |
| `touch` | `/bin/touch` | creates an empty file | 0, 1 |
| `cp` | `/bin/cp` | copies a file | 0, 1 |
| `mv` | `/bin/mv` | renames a file | 0, 1 |
| `ps` | `/bin/ps` | lists the processes: pid, parent, uid, state, name | 0 |
| `kill` | `/bin/kill` | stops a process the caller may stop | 0, 1, 2 |
| `mount` | `/bin/mount` | mounts the data disk | 0, 1 |
| `umount` | `/bin/umount` | flushes and unmounts the filesystem | 0, 1 |
| `mkfs` | `/bin/mkfs` | formats the data disk (explicit, destructive) | 0, 1 |
| `dmesg` | `/bin/dmesg` | writes the newest bytes of the kernel log | 0, 1, 2 |
| `chmod` | `/bin/chmod` | changes the permissions of a file | 0, 1 |
| `chown` | `/bin/chown` | changes the owner of a file (owner of the machine) | 0, 1 |
| `runas` | `/bin/runas` | runs a program with another user number | 0, 1, 2 |
| `hello` | `/bin/hello` | the example program | 0 |

The built-ins of the shell are `help`, `pwd`, `cd`, `echo`, `mem`, `sync`,
`clear`, `true`, `false`, `exit`, `shutdown` and `reboot`. `cd` changes
the working directory of the shell; every other command runs as a child
process. The programs `/bin/echo`, `/bin/pwd`, `/bin/true` and
`/bin/false` are still installed (every file of `userland/src/bin` is),
but the shell runs its built-in when the name is `echo`, `pwd`, `true`
or `false`; run the program by its path (`/bin/echo`). The complete
contract of every command is in `docs/native-commands.md`.

### Redirection

`command > file` truncates the file and writes the standard output of the
program into it. `command >> file` appends. `command < file` makes the
file the standard input. The shell opens the file. For a program it
passes its descriptor to the child with `spawn_stdio` (the kernel
duplicates the handle for the child) and closes its own descriptor before
it waits. For a built-in it uses `dup2` and restores the old descriptors
afterwards. A redirection that cannot be opened stops the command with
status 1. The standard error is never redirected. The shell waits for the
child, reports its status and keeps running.

### Command line

A line holds up to four commands separated by `;`, up to 32 words per
command of up to 255 bytes each, and up to 256 bytes in total (the line
itself is limited to 256 bytes by the console; a longer line is
discarded as a whole). Words are separated by spaces and tabs; single
and double quotes and the backslash quote a character. `$?` is replaced
by the status of the previous command. A line that is empty or that
starts with `#` is ignored. A line that the parser rejects is not run at
all. The first word of a command names it: a built-in, a program of
`/bin`, or a path. An unknown name prints `sh: name: command not found`
(status 127); a program that the kernel refuses to start prints `sh:
name: text` (status 126). A program prints `exit status: N` when it
ends.

## Error behavior

| Situation | Behavior |
|-----------|----------|
| missing argument | usage text on the standard error, exit status 2 |
| unknown option, invalid value, too many arguments | message and exit status 2 |
| command that does not exist | `sh: name: command not found`, exit status 127 |
| command that the kernel refuses to start | `sh: name: text`, exit status 126 |
| line rejected by the parser (quote not closed, too many words) | `sh: text`, the line is not run, exit status 2 |
| missing file | message `name: path: no such file or directory`, exit status 1 |
| no permission | message `name: path: permission denied`, exit status 1 |
| medium failure | message with the error text, exit status 1 |
| program not found by the shell | `sh: name: command not found`, the shell continues |
| program that faults | the kernel ends it with status 255; the shell continues and reports the status |
| `exit` | the shell ends; init reaps the remaining children and ends; the kernel restores its baseline |
| invalid service manifest | init prints `init: manifest: ...` and the `init: recovery:` lines, starts one shell without services, ends with status 1 |
| service that fails past its restart limit | init prints `init: recovery: service name failed: ...`, never restarts it again, and keeps the session running; init ends with status 1 |
| child left to init by a process that ended | init reaps it at the end of the session (`init: orphan pid=... exited with status ...; reaped`) |

## Test mapping

| Test | Where |
|------|-------|
| the shell answers the built-ins | `Kernel/tests/userland.rs` |
| sequential commands, `$?`, unknown command | `Kernel/tests/userland.rs`: `the_shell_runs_sequential_commands_and_reports_the_previous_status` |
| redirection `>`, `>>`, `<`, failed redirection | `redirection_writes_appends_and_reads_files` |
| every utility launches and returns its status, children reaped, baselines restored | `each_utility_launches_and_returns_its_exit_status` |
| misuse reports status 2 | `the_shell_reports_misuse_with_status_2` |
| long line, too many words, unclosed quote | `a_long_line_and_too_many_words_are_rejected_without_running_anything` |
| permissions and directories | `permissions_are_enforced_and_directories_are_checked` |
| parser, command argument parsers, console line reader | `cargo test -p kernel --lib`: `shell::tests`, `commands::tests`, `console::tests` |
| the shell runs a program and reports its status | `Kernel/tests/userland.rs` |
| the shell reports unknown commands and missing files | `Kernel/tests/userland.rs` |
| persistence of a file written by the shell | `Kernel/tests/storage.rs` |
| exit status of the scheduler programs | `Kernel/tests/scheduler.rs` |
| library and program helpers | `Kernel/src/fs/tests.rs`, `userland` unit tests |
| the manifest parser and the service manager | `Kernel/src/service.rs`, `service::tests` |
| init as the supervisor, recovery, restart limits, orphans | `Kernel/tests/userland.rs`, `docs/phase9-service-lifecycle.md` |

## Known limitations

- The shell has no variables other than `$?`, no pipes, no job control, no
  history, no globbing, no `&&` and `||` and no here-documents.
- There is no standard error redirection (`2>`), and a command may have one
  input and one output redirection; the last one wins.
- `cat` without a file and without a redirection reads the console and does
  not end (the console has no end-of-file).
- `exit N` with `N` not 0 makes init restart the session shell (its policy
  is `on-failure`).
- A program cannot receive more than 256 bytes of argument text.
- The timestamps of files are not changed by a program.
- `ps` shows the name of the program as the kernel knows it.
- The programs are installed by the kernel at boot; a changed program
  needs a new kernel image.

## Deferred work

- Pipelines (need a pipe model).
- Job control and signals.
- A minimal environment and quoting.
- Programs that are loaded from the disk after the kernel is built.

## Exit criteria

- A user can navigate the filesystem, create, read, copy, move and remove
  files, inspect processes, observe failures, and continue using the
  shell after a child fails.
- The utilities work after a reboot, with the files and the programs on
  the data disk.
