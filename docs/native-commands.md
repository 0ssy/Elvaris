# Native commands: the Elvaris userland

This document is the contract of every command of the native userland of
Elvaris (Phase 10). It lists the syntax, the accepted arguments, the output,
the exit codes, the error messages, the permissions, the resource limits, the
behavior on missing paths and the behavior on invalid arguments. Everything
described here is implemented in `userland/src/bin/*.rs` on top of the
library `userland/src/lib.rs`, and uses the native ABI of the kernel
(`docs/native-abi.md`) and the filesystem calls; no command has a private
path into the kernel. The behavior described is the behavior that the host
tests (`cargo test -p kernel --lib shell:: commands:: console::`) and the
QEMU tests (`cargo test -p kernel --test userland`, `--test storage`) check.

## Exit status conventions

| Status | Meaning |
| --- | --- |
| 0 | Success. |
| 1 | The operation failed: a missing file, a permission failure, a failed write, a failed wait. |
| 2 | The command line was misused: wrong number of arguments, an unknown option, a value that cannot be parsed, or a shell syntax error. |
| 126 | The shell found the program but the kernel refused to start it (for example a permission failure or a resource limit). |
| 127 | The shell found no program of that name. |
| N | `exit N` ends the shell with `N` (0 to 255). A program may end with any status; the shell reports it as `exit status: N`. |

Every program of `/bin` writes its errors to the standard error, never to the
standard output, and keeps going after a failed argument (for example `ls a
b` where `a` is missing still lists `b`) with status 1. The shell keeps
running after every failure. A program's error line has the form `name:
path: text`, where `text` is the text of the error from `userland::errno`.
The shell's own errors start with `sh:`.

The programs are started by the shell as child processes with the
`spawn_stdio` call (syscall 41) when a redirection is present, and with
`spawn` (syscall 38) otherwise; the shell then waits with `wait_status`
(syscall 40). The kernel reaps the child exactly once, and the resource
baseline of the kernel is restored after every program.

## Compatibility table

| Command | Kind | Native ABI calls used | Non-POSIX differences |
| --- | --- | --- | --- |
| `help` | built-in of the shell | none | Prints the list of commands; no `--help` anywhere. |
| `pwd` | built-in | `getcwd`-like state of the shell | Prints the path of the shell, one line. |
| `cd` | built-in | `stat` (to check the directory) | Only a directory; `cd` alone goes to `/`. |
| `echo` | built-in | `write` | `-n` only; no escape processing; no options other than `-n`. |
| `mem` | built-in | `memory_info` (syscall 14) | Prints frames, not bytes. |
| `sync` | built-in | `sync` (syscall 15) | Writes back the data disk. |
| `clear` | built-in | `write` | Writes the ANSI clear sequence. |
| `true`, `false` | built-in | none | `true` gives 0, `false` gives 1. |
| `exit` | built-in | none | Optional status 0 to 255; no traps. |
| `shutdown`, `reboot` | built-in | `shutdown` (syscall 17), `reboot` (syscall 18) | End the shell with 0. |
| `ls` | program | `open_dir`, `read_dir`, `stat` | `-l` only; sizes, owners and permissions in the kernel's own encoding. |
| `cat` | program | `open`, `read`, `write`, `close` | Without a file it copies the standard input; no `-n`. |
| `mkdir` | program | `mkdir` (syscall 24) | `-p` only; no mode argument. |
| `rm` | program | `unlink`, `rmdir` | `-f`, `-r` only; no confirmation. |
| `touch` | program | `open` with `CREATE` | Creates missing files; the timestamps of existing files are not changed. |
| `cp` | program | `open`, `read`, `write`, `stat` | One source, one destination; no options. |
| `mv` | program | `rename` (syscall 25), `stat` | One source, one destination. |
| `chmod` | program | `chmod` (syscall 26) | Octal mode of one digit, 0 to 7 (read 1, write 2, execute 4). |
| `chown` | program | `chown` (syscall 27) | `uid` or `uid:gid`; owner of the machine only. |
| `ps` | program | `proc_list` (syscall 16) | Fixed 16-entry table; no options. |
| `kill` | program | `kill` (syscall 22) | One or more pids; no signals. |
| `dmesg` | program | `dmesg` (syscall 13) | `-n count` only; count is bytes from the end of the log. |
| `mount` | program | `mount` (syscall 29) | Path `/` or `data`; owner of the machine only. |
| `umount` | program | `umount` (syscall 30) | Owner of the machine only. |
| `mkfs` | program | `mkfs` (syscall 28) | Formats the data disk; owner of the machine only. |
| `runas` | program | `setuid` (syscall 12), `exec` | Owner of the machine only; the identity cannot be taken back. |

## The shell (`/bin/sh`)

Syntax:

```text
line      := command ( ';' command )*
command   := word+ [ '<' file ] [ '>' file | '>>' file ]
```

- At most 4 commands in a line, at most 32 words in a command, at most 255
  bytes in a word, at most 256 bytes in a line and at most 256 bytes of
  argument text for one program (the limit of the kernel).
- A line that is longer than 256 bytes is discarded as a whole by the kernel;
  the shell prints `sh: the line is longer than 256 bytes; it was
  discarded` and waits for a new line. A command with more than 32 words is
  rejected with `sh: a command has more than 32 words`; a word that does not
  fit is rejected with the error of the parser. A line that the parser
  rejects is not run at all, and the status is 2.
- Words are separated by spaces and tabs. Single and double quotes and the
  backslash quote a character. `$?` is replaced by the status of the previous
  command (0 at the start).
- A line that is empty, or whose first word starts with `#`, is ignored.
- The first word names the command: a built-in, a path with a separator, or
  a program of `/bin`. An unknown name prints `sh: name: command not found`
  and the status is 127.
- A program prints `exit status: N` after it ends. The shell continues after
  any status. A command that cannot be started prints `sh: name: text` and
  the status is 126.
- `command > file` truncates the file, `>> file` appends, `< file` makes the
  file the standard input. The shell opens the file and gives the child its
  own handle with `spawn_stdio`; a built-in uses `dup2` and restores the old
  descriptors afterwards. A redirection that cannot be opened stops the
  command with status 1 and the message `sh: path: text`. The standard error
  is not redirected. Only the last output and the last input redirection of
  a command are used.
- `exit` without a number ends the shell with 0; `exit N` with `N` from 0 to
  255 ends it with `N`; anything else prints `sh: exit: N: not a number from
  0 to 255` and the status is 2.

## Built-in commands

### `help`

- Syntax: `help`. No arguments. Output: the list of built-in commands, the
  programs, the redirection forms, `;` and `$?`. Status 0.
- Arguments are ignored.

### `pwd`

- Syntax: `pwd`. No arguments. Output: the current directory of the shell,
  one line, then a newline. Status 0. Arguments are ignored.

### `cd`

- Syntax: `cd [directory]`. Without an argument it goes to `/`. Output:
  none. Status 0 on success, 1 on failure (`sh: cd: path: text`, for example
  `not a directory` or `no such file or directory`), 2 with more than one
  argument (`sh: cd: too many arguments`).

### `echo`

- Syntax: `echo [-n] [word...]`. Writes the words separated by one space;
  `-n` suppresses the final newline. No escape processing, no `-e`, no
  `-E`. Status 0, or 1 if the output cannot be written (`sh: echo: the output
  could not be written`).

### `mem`

- Syntax: `mem`. Output: `memory: T frames total, U used, F free`. Status
  0, or 1 with `sh: mem: text`.

### `sync`

- Syntax: `sync`. No output. Writes the dirty data back to the data disk.
  Status 0, or 1 with `sh: sync: text`.

### `clear`

- Syntax: `clear`. Writes `ESC[2J ESC[H` to the standard output. Status 0.

### `true`, `false`

- Syntax: `true`, `false`. No output. Status 0 and 1.

### `exit`

- Syntax: `exit [status]`. See the shell section above.

### `shutdown`, `reboot`

- Syntax: `shutdown`, `reboot`. They end the shell with status 0 after the
  kernel call. The kernel then stops the machine (shutdown) or restarts it
  (reboot). The shell does not report a failure of the call.

## Programs

The general rules above apply to every program: the usage text is written
for a wrong number of arguments (status 2), an unknown option is reported
with status 2, an invalid value is reported with status 2, a missing file or
a permission failure with status 1.

### `ls`

- Syntax: `ls [-l] [path...]`. Without a path the current directory is
  listed. Without `-l`: the names, one per line; a directory first, with a
  trailing `/`. With `-l`: the kind, size, owner and permissions of every
  entry.
- A missing path prints `ls: path: no such file or directory` and the status
  is 1; the other paths are still listed. A path that is not a directory
  prints its own line. A directory that is too large for the table of the
  kernel is reported with the error of `read_dir`.
- `ls: unknown option` for an unknown option and `ls: usage: ls [-l]
  [path...]` for too many arguments (status 2).

### `cat`

- Syntax: `cat [file...]`. Writes the content of each file to the standard
  output. Without a file it copies the standard input to the standard
  output, which is how `cat < file` works.
- A file that cannot be read prints `cat: file: text` (for example
  `cat: /nope: no such file or directory`, `cat: /tmp/w: permission
  denied`, `cat: /tmp/dir: is a directory`) and the status is 1; the other
  files are still read. Without a file and with the console as the standard
  input, `cat` reads lines from the console until the end of the input
  (there is no end-of-file on the console yet), so it blocks.

### `mkdir`

- Syntax: `mkdir [-p] directory...`. Creates directories with permissions 7
  (read, write and execute) and the identity of the caller as owner.
- `-p` also creates the missing parents. An existing directory without `-p`
  is an error (`mkdir: path: file exists`, status 1).
- At most 16 names per command. `mkdir: usage: mkdir [-p] directory...` for
  no name or an unknown option (status 2).

### `rm`

- Syntax: `rm [-f] [-r] path...`. Without `-r` a directory is removed only
  when it is empty; `-f` hides the message of a missing file. At most 16
  names.
- `rm: path: text` (for example `no such file or directory`, `is a
  directory`) and the status is 1; the other names are still removed.
- `rm: usage: rm [-f] [-r] path...` for an unknown option or no name (status
  2).

### `touch`

- Syntax: `touch file...`. Creates the missing files (empty, with the
  identity of the caller as owner). A file that exists is left alone: the
  timestamps of a file are not changed by a program yet. `touch: path: text`
  with status 1 on failure; `touch: usage: touch file...` with no argument
  (status 2).

### `cp`

- Syntax: `cp source destination`. One source and one destination. When the
  destination is a directory the file is created in it with the name of the
  source. The destination is truncated and overwritten. `cp: path: text`
  with status 1; `cp: usage: cp source destination` for a wrong number of
  arguments (status 2). No options: a file over a directory is an error.

### `mv`

- Syntax: `mv source destination`. One source and one destination; the
  destination may be a directory (the source is moved into it). Renaming a
  file across directories of the same filesystem works; the kernel refuses a
  rename that would replace a non-empty directory. `mv: source: text` with
  status 1; `mv: usage: mv source destination` for a wrong number of
  arguments (status 2).

### `chmod`

- Syntax: `chmod mode path...`. The mode is one octal digit from 0 to 7
  (read 1, write 2, execute 4). `chmod: mode: not a mode from 0 to 7 in
  octal` with status 2 for a bad mode. `chmod: path: text` with status 1
  (for example `permission denied` when the caller is not the owner and not
  the owner of the machine). The owner of the machine may change any file.

### `chown`

- Syntax: `chown uid[:gid] path...`. `chown: value: not an owner uid or
  uid:gid` with status 2 for a bad value. Only the owner of the machine may
  use it (`chown: path: permission denied`, status 1 for any other
  identity). `chown: path: text` with status 1 on failure.

### `ps`

- Syntax: `ps`. No arguments (they are ignored). Output: the header ` PID
  PPID    UID STATE     NAME` and one line per process that the caller may
  see (its own processes and the processes of its user). Status 0, or 1 with
  `ps: text`. The table has 16 entries; the kernel refuses more.

### `kill`

- Syntax: `kill pid...`. `kill: pid: not a process number` with status 2
  for a value that is not a positive number. `kill: usage: kill pid...` with
  no argument (status 2). `kill: pid: text` with status 1 when the process
  does not exist or the caller may not stop it (`not permitted`). The owner
  of the machine may stop any process; a user may stop the processes that
  have its identity. No signals.

### `dmesg`

- Syntax: `dmesg [-n count]`. Writes the newest bytes of the log of the
  kernel; `count` limits the number of bytes written, counting from the
  end. `dmesg: count: text` with status 2 for a bad count; `dmesg: usage:
  dmesg [-n count]` for an unknown option or too many arguments (status 2).
  `dmesg: text` with status 1 when the call fails. At most 4096 bytes.

### `mount`

- Syntax: `mount [path]`. Without a path the data disk is mounted on `/`.
  `mount: usage: mount [path]` for too many arguments (status 2). Only the
  owner of the machine may use it (`mount: path: permission denied`, status
  1 for any other identity). No file may be open on the filesystem that is
  replaced (`mount: path: text`).

### `umount`

- Syntax: `umount [path]`. Writes the files back and detaches the data disk.
  `umount: usage: umount [path]` for too many arguments (status 2). Owner of
  the machine only.

### `mkfs`

- Syntax: `mkfs`. No argument (`mkfs: usage: mkfs`, status 2 for one). The
  old files of the data disk are lost; the new filesystem is mounted on `/`
  (`mkfs: the data disk is formatted and mounted on /`). Owner of the
  machine only.

### `runas`

- Syntax: `runas uid program [arguments...]`. Only the owner of the machine
  may use it (`runas: text`, status 1). `runas: value: not a user number`
  with status 2 for a bad uid. `runas: usage: runas uid program
  [arguments...]` with too few arguments (status 2). The program that runs
  gets the identity of the user; it cannot get it back.

## Permissions

The filesystem checks the identity of the process on every call: the owner
of a file is checked first, then the owner of the machine (`Owner::System`
matches every identity). The programs of `/bin` and the files of `/etc` are
owned by the owner of the machine and the permissions are the ones the
service manifest sets. `chmod` with a mode without read or write removes
the access for every identity (see the QEMU test
`permissions_are_enforced_and_directories_are_checked`). See the Phase 11
review for the remaining gaps.

## Resource limits

| Limit | Value |
| --- | --- |
| Line of the console | 256 bytes; a longer line is discarded |
| Commands per line | 4 |
| Words per command | 32 |
| Bytes per word | 255 |
| Argument text of one program | 256 bytes |
| Names per command of `mkdir`, `rm`, `ls` | 16 |
| Processes of the machine | 16 |
| Open handles per process | 32 (the kernel table holds 32 files) |
| Length of a path | 1024 bytes |
| Log of `dmesg` | 4096 bytes |
| Processes listed by `ps` | 16 |

## Behavior on missing paths and invalid arguments

| Situation | Result |
| --- | --- |
| Missing file for `cat`, `ls`, `rm`, `mv`, `cp` | `name: path: no such file or directory`, status 1 |
| Directory where a file is expected (`cat /tmp/dir`) | `cat: /tmp/dir: is a directory`, status 1 |
| File where a directory is expected (`cd file`) | `sh: cd: file: text` (`not a directory` or `no such file or directory` as the kernel reports it), status 1 |
| File where a directory is expected (`ls file`) | The line of the file, status 0 |
| Empty path (`cat ""`) | The path of the shell (`cwd`) |
| Unknown option (`ls -z`) | `ls: unknown option: -z`, status 2 |
| Too many arguments (`cp a b c`) | Usage text, status 2 |
| Bad value (`chmod 9 x`, `chown x`, `kill a`, `dmesg -n x`) | The value with the reason, status 2 |
| Read-only filesystem (`storage`: a read-only data disk) | The call fails with the error of the filesystem; status 1 |
| Exhaustion of processes or handles | The kernel refuses the call; the shell prints `sh: name: text` with status 126 or the program prints the error with status 1 |

## Known limitations

- No pipes, no background jobs (`&`), no variables other than `$?`, no
  globbing, no history, no command substitution, no here-documents, no
  `&&` and `||`.
- The standard error is not redirected and there is no `2>` form.
- Only one `<` and one `>` or `>>` per command; the last one wins.
- `cat` without a file and without a redirection reads the console and
  never ends.
- `exit N` with `N` not 0 makes `init` restart the session shell (the
  policy of the shell service is `on-failure`), and the banner of the shell
  appears again. `exit` with 0 ends the shell and `init` leaves the machine
  running until the console has no shell.
- The timestamps of files are not changed by a program.
- A program cannot be started with more than 256 bytes of argument text;
  the shell prints `sh: name: the arguments are longer than 256 bytes`
  before the kernel would refuse it. (`PATH_MAX` is 256 in the userland
  library; the kernel's limit is 256 bytes of argument text and 256 bytes
  per argument.)
- `ps` shows the processes that the caller may see; there are no other
  states than the ones the kernel has.
