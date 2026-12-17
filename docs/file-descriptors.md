# File descriptors and the console (Phase 8)

## Purpose

This document is the contract between a native program of Elvaris and the
kernel for I/O. A program reaches the console and the filesystem through
descriptors only. It never sees a handle of the filesystem, a device or a
buffer of the kernel. The document is written for the authors of the
programs of `userland/`, for the tests, and for anyone who has to read or
change `Kernel/src/user/syscall.rs` and `Kernel/src/process/process.rs`.

## Scope

- The standard descriptors 0, 1 and 2, and their default meaning (console).
- The per-process descriptor table, the handle table, and their limits.
- `open`, `close`, `read`, `write`, `seek`, `truncate`, `dup`, `dup2`,
  `stat` and `getdents` as they act on descriptors and paths.
- Inheritance: which descriptors a child of `spawn` receives.
- The console: reading a line, echoing, backspace, end of input.
- Redirection in the shell: `command > file`, `command >> file`,
  `command < file`.

## Non-goals

- Pipes, sockets, `select`, asynchronous I/O, signals.
- A `fork` that copies a program: a program creates a child with `spawn`,
  which loads a program from the filesystem.
- File locking, `O_NONBLOCK`, per-descriptor flags beyond the open mode.
- A terminal device: the console is not a file of the filesystem.
- A `fcntl` interface.

## Invariants

1. Descriptor 0 is the standard input, 1 the standard output and 2 the
   standard error. They start as the console. A program may replace them
   with files through `dup2`, which is how the shell redirects.
2. A descriptor below 3 that holds a file is valid: it is the same object
   in the table as any other descriptor.
3. A process owns at most `MAX_RESOURCES` (8) open files. A descriptor
   that stands for the console uses no resource. The table has
   `FIRST_FD + MAX_RESOURCES` slots; `FIRST_FD` is 3.
4. Every handle a descriptor holds is registered in the resource table of
   the process, and every registered handle is held by at least one
   descriptor. The kernel checks this invariant with a debug assertion
   after every change of the table.
5. A handle that two descriptors hold (through `dup` or `dup2`) is
   registered once. Two descriptors that `dup` created share one file
   description: they share the position in the file.
6. The position of a descriptor is a property of its file description.
   `read` and `write` advance it; `seek` sets it.
7. The kernel validates every user pointer and length before it touches
   the memory of the program. A descriptor number that is not open is
   rejected with `BAD_FILE_DESCRIPTOR` (15).
8. A program cannot see the handles, the tables or the memory of another
   process.

## Data contract

| Call | Arguments (registers rdi, rsi, rdx, rcx) | Result |
|------|-------------------------------------------|--------|
| `open` | path, length, flags | new descriptor, or a negative error |
| `close` | descriptor | 0, or a negative error |
| `read` | descriptor, buffer, length | bytes read (0 at the end of a file), or a negative error |
| `write` | descriptor, buffer, length | bytes written, or a negative error |
| `seek` | descriptor, offset | new position, or a negative error |
| `truncate` | path, length | 0, or a negative error |
| `dup` | descriptor | new descriptor, or a negative error |
| `dup2` | descriptor, new descriptor | the new descriptor, or a negative error |
| `stat` | path, length, buffer | bytes written into the buffer, or a negative error |
| `getdents` | path, length, buffer, buffer length | bytes written into the buffer, or a negative error |

The open flags are a bit mask: `0x1` read, `0x2` write, `0x4` create,
`0x8` truncate, `0x10` append, `0x20` exclusive. At least one of read and
write is required.

### Descriptor allocation

`open` and `dup` give the lowest free descriptor at or above `FIRST_FD`.
A program that replaces a standard descriptor uses `dup2`, which names the
target descriptor. `close` frees a descriptor; the next allocation reuses
it.

### Inheritance

`spawn` and `exec` create a child with its own table: descriptors 0, 1
and 2 are the console, and the program opens what it needs itself. The
child never inherits the handles of its parent. A shell redirects the
output of a program by opening the file, passing the descriptor to the
child as its standard output, and closing its own copy after the child
ends. See `userland/src/bin/sh.rs`.

### Closing on exit

When a program ends, the kernel closes every handle the program still
holds, frees its resources and restores the baseline of the frame
allocator before the parent continues. A descriptor that was duplicated
does not close the description until the last descriptor goes.

### Descriptor limits and exhaustion

A program that holds `MAX_RESOURCES` files and opens one more receives
`TOO_MANY_OPEN_FILES` (8). The filesystem has its own limit of handles;
it reports the same code.

## Console contract

The console is the serial port of the machine (COM1). It is the only
input and output device of the userland.

- **Input buffering.** The kernel reads the bytes of the UART into a ring
  buffer in the interrupt handler. A program that reads a line waits
  (it spins, with interrupts enabled) until the newline arrives.
- **Line reading.** `read(0, buffer, length)` returns one line without
  the newline. The line ends at the newline, at the end of the buffer, or
  at the end of the input. The carriage return is ignored; backspace and
  delete remove the last character and the console erases it from the
  display. Characters that do not fit into the buffer are dropped (the
  line is cut at the length of the buffer).
- **Echo.** The kernel echoes what it reads, so a person sees the text
  they type. A program cannot turn the echo off.
- **Newline.** A line feed that does not follow a carriage return is
  written as a carriage return and a line feed, so text stays in the
  column it started in.
- **EOF.** There is no end of input on the console: `read(0)` never
  returns 0. A file at its end returns 0.
- **Error output.** Descriptor 2 is the console like descriptor 1. The
  programs of the userland write errors to it.
- **Multiple readers.** One program reads the console at a time: the
  shell reads the line, then waits for the program it started. There is
  no arbitration of two readers.
- **Termination while blocked.** A process that is blocked on input and
  is stopped with `kill` leaves the read: the kernel does not resume it.
  The console remains usable for the shell.

## Error behavior

| Condition | Result |
|-----------|--------|
| descriptor not open, or `>= MAX_FDS` | `BAD_FILE_DESCRIPTOR` (15) |
| `close` of a descriptor that is not open | `BAD_FILE_DESCRIPTOR` (15) |
| `read` of a descriptor that stands for a directory | `IS_A_DIRECTORY` (13) |
| `write` of a descriptor that was opened without write | `BAD_FILE_DESCRIPTOR` (15) or `PERMISSION_DENIED` (2) |
| more than `MAX_RESOURCES` open files | `TOO_MANY_OPEN_FILES` (8) |
| buffer or length not usable by the program | `INVALID_ARGUMENT` (3) |
| path that does not exist | `NOT_FOUND` (1) |
| path without permission | `PERMISSION_DENIED` (2) |
| filesystem not mounted | `NOT_MOUNTED` (9) |
| medium failure | `IO` (4) |

## Test mapping

| Test | Where |
|------|-------|
| descriptor allocation, close, reuse | `Kernel/src/process/process.rs` (unit tests) |
| descriptor inheritance, redirection | `Kernel/tests/userland.rs` (shell runs `hello`, redirects `echo`) |
| redirection across reboot | `Kernel/tests/storage.rs` (`echo ... > /tmp/note`, `cat /tmp/note`) |
| invalid descriptors, bad pointers | `Kernel/src/user/tests.rs` |
| descriptor-limit exhaustion | `Kernel/src/process/process.rs` (unit tests) |
| console line reading, backspace, long line | `Kernel/src/console.rs` (unit tests) |
| EOF of a file | `Kernel/src/fs/tests.rs` |

## Known limitations

- Eight open files per process. The shell uses at most three for one
  redirection.
- No pipes: a shell cannot connect two programs. Redirection to and from
  files is the only connection.
- The console is a line device: a program cannot read a byte at a time
  without the kernel waiting for the newline.
- The descriptor table of a program is not inherited by a child. A child
  that wants a file opens it again.
- Two `open` calls of the same name give two file descriptions with two
  positions.

## Deferred work

- Pipes and `select`.
- `fork`.
- Terminal ioctls and window size.
- File descriptors that name a device.
- Inheritance of descriptors through an `execve`-like call.

## Exit criteria

- Native programs perform I/O through the documented calls only.
- Descriptor inheritance is tested.
- Redirection is implemented (`sh`).
- The console behaves deterministically: tests of the line reader and of
  the shell over QEMU pass.
