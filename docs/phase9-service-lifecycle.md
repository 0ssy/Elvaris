# Phase 9: init and the service lifecycle

## Purpose

This document records what the service supervisor of Elvaris does after
Phase 9: the manifest format, the parser, the lifecycle state machine, what
`/init` does with it at boot, the new `wait_status` system call, and the
tests that prove each claim. Every statement here describes behavior that is
implemented and covered by a test.

## Scope

- `Kernel/src/service.rs`: the manifest parser and the `ServiceManager`
  policy state (host tested).
- `Kernel/src/user/syscall.rs`: syscall 40, `wait_status`.
- `Kernel/src/process/mod.rs`: orphan reparenting to init and the kernel
  reap of leftover children after init ends.
- `userland/src/bin/init.rs`: the supervisor.
- `Kernel/src/user/programs/orphan.rs`: the test programs
  `/bin/orphan-parent` and `/bin/orphan-child`.
- `Kernel/tests/userland.rs`: the QEMU integration tests.

## Non-goals

- Starting services in parallel, dependencies between services, or a socket
  activation model. init starts the services one after the other, in the
  order of the manifest.
- Interactive control of services (start, stop, restart commands).
- Signals other than the existing kill used to stop children at the end of
  the session.
- A second manifest format or a binary manifest.

## The manifest

The manifest is `/etc/services`, installed by the kernel at boot
(`Kernel/src/storage.rs`) with this content:

```text
# Elvaris service policy v1
shell /bin/sh on-failure 3
```

Each line holds one service, or nothing:

```text
# name program restart-policy max-restarts
shell /bin/sh on-failure 3
```

### Limits and rules

| Rule | Value | Enforced by |
|------|-------|-------------|
| maximum manifest size | 1024 bytes | `MANIFEST_MAX_BYTES`; init rejects a larger file |
| maximum line length | 128 bytes without the line ending | `MAX_LINE_LENGTH` |
| maximum service name length | 16 bytes | `MAX_NAME_LENGTH` |
| maximum program path length | 64 bytes | `MAX_PROGRAM_LENGTH` |
| maximum services | 8 | `MAX_SERVICES` |
| maximum restart limit | 10 | `MAX_RESTARTS_LIMIT` |
| restart policies | `never`, `on-failure`, `always` | `RestartPolicy` |
| restart limit | decimal, 0 to 10, leading zeroes allowed | `parse_restart_limit` |
| program namespace | `/bin/` only, no empty, `.` or `..` components, characters `A-Z a-z 0-9 . _ -` | `validate_program` |
| service name | `a-z 0-9 - _`, starting with a letter or a digit | `validate_name` |

Lines end with `\n` or `\r\n`; the last line may omit the ending. Leading
and trailing spaces and tabs are ignored. Empty lines are ignored. A line
whose first non-blank character is `#` is a comment and is ignored; a
comment after the fields of a service line is not supported, because the
fifth field makes the line malformed. Fields are separated by spaces or
tabs.

The parser rejects the whole manifest on the first bad line; it never skips
a line. It allocates nothing, never panics on arbitrary bytes, and returns
the 1-based number of the failing line with the reason. The program
existence check is a caller-supplied predicate: init passes a predicate
that checks `/bin/<name>` exists and is executable. A manifest without any
service is rejected (`ManifestError::Empty`).

The services keep the order of their lines. Duplicate names are rejected.
A name that appears twice, a ninth service, an unknown policy, a restart
limit of 11, a path outside `/bin/` and an unknown program are all
rejections of the whole manifest.

### Error text

The parser's error descriptions are stable text used by init
(`ManifestError::description`):

| Error | Description |
|-------|-------------|
| `Empty` | `the manifest defines no service` |
| `TooLarge` | `the manifest is too large` |
| `LineTooLong` | `the line is too long` |
| `FieldCount` | `the line does not have four fields: name program policy max-restarts` |
| `InvalidName` | `the service name is not valid` |
| `InvalidProgram` | `the program is not an absolute path in /bin` |
| `UnknownPolicy` | `the restart policy is not never, on-failure or always` |
| `InvalidRestartCount` | `the restart limit is not a number from 0 to 10` |
| `DuplicateService` | `the service is defined twice` |
| `TooManyServices` | `the manifest defines too many services` |
| `UnknownProgram` | `the program does not exist or cannot be executed` |

A rejected line carries its 1-based number in `ManifestErrorAt`; the error
`TooLarge` is not about a line and carries line 0.

init prints `init: manifest: /etc/services:<line>: <description>` for a
parse failure. An unreadable file prints
`init: manifest: /etc/services: <errno text>` and a file with non-text bytes
prints `init: manifest: /etc/services: the file is not text`.

## The lifecycle

`ServiceManager` holds at most `MAX_SERVICES` records. Each record has a
state:

```text
Stopped --start--> Starting --spawned--> Running --exit--> Stopped
                       |                     |
                       |                     +-- failure, attempts left --> RestartPending --start--> Starting
                       |                     +-- failure, attempts used --> Failed
                       +-- spawn failed ---- (same restart policy as an exit)
```

- `never`: a restart is never requested, after a success or a failure.
- `on-failure`: a restart is requested when the child ends with a status
  other than 0, until the number of restarts equals the configured limit.
  A child that ends with status 0 stays `Stopped`.
- `always`: a restart is requested after a success and after a failure,
  until the limit.
- `Failed` is terminal. A failed service is never started again.

The manager protects the following invariants, each with a host test in
`service::tests`:

- a service is started from `Stopped` or `RestartPending` only; a second
  start of a `Running` service fails with `StartError::NotStopped`;
- `spawned` is accepted only in `Starting`, and a second spawn is rejected
  (`duplicate_spawn_is_rejected`);
- the pid must belong to the service: a pid that another service owns or
  that the service does not know is rejected, and the state does not change
  (`a_service_cannot_claim_another_services_pid`, `pid_mismatch_cannot_change_service_state`);
- a spawn failure uses the same restart policy as a child failure
  (`spawn_failures_use_the_restart_policy`);
- the restart count cannot overflow and cannot exceed the limit
  (`restart_count_cannot_overflow`);
- stopping a running service ignores the policy and goes straight to
  `Stopped` (`stopping_a_running_service_ignores_the_policy`);
- cancelling removes a pending restart without touching other states;
- invalid pids are rejected (`invalid_pids_are_rejected`);
- the table rejects a ninth registration (`registration_rejects_duplicates_and_capacity`).

## init as the supervisor

`/init` is the first userland program. At boot it:

1. reads `/etc/services` into a 1024-byte buffer and parses it with the
   program predicate;
2. registers the services in order, prints
   `init: service <name>: registered: program=<path> policy=<policy> max-restarts=<n> (slot <i>)`;
3. prints `init: <n> service(s) in the manifest; session service: <first name>`;
4. starts the services in order (`init: service <name>: started (pid=<pid>)`);
5. loops: when a service is in `RestartPending`, it starts it
   (`init: service <name>: restarted (pid=<pid>)`); otherwise it blocks in
   `wait_status(0)` and reports each child
   (`init: service <name> exited with status <s>; restarting (<n>/<limit>)`
   or `... ; it stays stopped`);
6. at a terminal failure prints
   `init: recovery: service <name> failed: restart limit of <n> reached after status <s>; it will not start again`;
7. ends the session when the first service (the session service) is
   stopped or failed; it then cancels every pending restart, asks every
   remaining child to stop with kill, and reaps every child in a loop of at
   most 128 steps (`MAX_DRAIN_STEPS`);
8. prints `init: services settled: <r> registered, <r> running, <r> stopped, <r> failed`
   and ends with status 1 when any service is failed, otherwise 0.

The supervision loop has a fixed bound of 4096 steps
(`MAX_SUPERVISION_STEPS`). A service that fails and is restarted without
end cannot loop forever: the restart limit stops it, and the step bound is
a second guard.

### Recovery state

The recovery state of Phase 9 is implemented as follows and is tested:

- **Invalid manifest.** init starts one `/bin/sh` without services after
  printing `init: recovery: <reason>` and
  `init: recovery: starting the shell without services`. When the shell
  ends, init prints `init: recovery: the recovery shell ended with status <s>`
  and ends with status 1. It never starts a service in this state.
- **Terminal service failure.** init prints the `init: recovery: service ...`
  line, does not restart the service, and continues with the other
  services and the session shell. The session ends with status 1 and the
  kernel reports `userland ended: outcome=Exited(1)`.
- **A failed session service.** When the first service fails for good,
  there is no session left to keep. init ends after the bounded drain and
  the summary, with status 1. This is the case that would otherwise
  loop; it is tested with `first /bin/false on-failure 1`.

init never re-executes itself, so a boot loop is not possible from a
manifest that the parser accepts.

### A clean exit does not restart

A shell that exits with status 0 is `Stopped` under `on-failure`; init does
not restart it. A test counts the start marker exactly once and asserts
that no `restarting (` marker appears.

## wait_status, syscall 40

```text
wait_status(pid, buffer, length)
```

- `pid`: a child of the caller, or 0 or -1 (all ones) for any child.
- `length`: must be 16 (`WAIT_STATUS_SIZE`).
- `buffer`: a writable user range of 16 bytes, checked before the caller
  blocks.

On success the kernel writes the pid of the reaped child as a little-endian
`u64` and the status as a little-endian `i64`, and returns the pid. The
status has the meaning of the result of `wait`: the exit status, or
`-KILLED` (-14) for a killed child, or 255 for a faulted or rejected child.

The kernel checks the arguments before blocking: a wrong length, an
unwritable pointer or a missing child returns `INVALID_ARGUMENT` or
`NOT_FOUND`, and the buffer is not written. The record address is kept in
the process while it is blocked, and the wake path that reaps the child
writes the record, so a blocked caller learns the pid without a second
lookup. The new call keeps the existing `wait` (syscall 12) unchanged.
`abi.rs` records syscall 40 as the last assigned call.

## Orphans

When a process ends, its children are reparented to init (pid 1), as the
existing process tests `parent_exit_cancels_wait_and_reparents_child`
show. A child that init does not know from the manifest is an orphan. init
kills it when the session ends and reaps it:
`init: orphan pid=<pid> exited with status <s>; reaped`. If init itself
ends while a child is left, the kernel reaps it and prints
`Elvaris kernel: process: reaped orphan pid=<pid>`. Each exited child is
reaped exactly once: the supervisor records it with `find_pid` and the
summary, and the kernel reap only handles what is left after init ended.

## Tests

### Host tests (`service::tests`, `cargo test -p kernel --lib service::tests`)

Parser: `empty_manifest_is_rejected`, `comments_only_manifest_is_empty`,
`one_valid_service_is_parsed`,
`several_valid_services_keep_the_order_of_the_lines`,
`blank_lines_and_crlf_line_endings_are_accepted`,
`malformed_field_counts_are_rejected`, `invalid_names_are_rejected`,
`programs_outside_the_program_namespace_are_rejected`,
`unknown_restart_policies_are_rejected`, `invalid_restart_counts_are_rejected`,
`duplicate_services_are_rejected`, `too_many_services_are_rejected`,
`overlong_lines_are_rejected`, `unknown_programs_are_rejected`,
`too_large_manifests_are_rejected`, `arbitrary_bytes_never_panic_the_parser`.

Manager: `table_push_bounds_the_service_count`,
`registration_rejects_duplicates_and_capacity`,
`lifecycle_requires_start_then_spawn`, `duplicate_spawn_is_rejected`,
`a_service_cannot_claim_another_services_pid`,
`pid_mismatch_cannot_change_service_state`, `unknown_and_empty_slots_are_rejected`,
`on_failure_restarts_with_a_bounded_attempt_count`,
`successful_on_failure_service_stops_without_restart`,
`restart_limit_of_zero_fails_at_the_first_failure`, `never_policy_never_restarts`,
`always_policy_restarts_after_success_and_is_bounded`,
`spawn_failures_use_the_restart_policy`,
`spawn_failure_is_rejected_outside_starting`,
`stopping_a_running_service_ignores_the_policy`,
`cancelling_removes_a_pending_restart_without_touching_other_states`,
`invalid_pids_are_rejected`, `restart_count_cannot_overflow`,
`error_texts_are_defined`.

The `user::abi::tests` cover the syscall table and its range.

### QEMU integration tests (`Kernel/tests/userland.rs`)

| Test | Proves |
|------|--------|
| `init_starts_the_shell_of_the_manifest_and_ends_cleanly` | init reads the installed manifest, starts the shell, reports the clean exit, the summary and `Exited(0)`, and the kernel baseline is restored |
| `a_clean_shell_exit_does_not_restart_the_shell` | exactly one start, no restart marker, no `restarting (` |
| `a_failed_service_is_restarted_up_to_its_limit_and_reaches_terminal_failure` | with `bad /bin/false on-failure 2`: one start, two restarts, no more; the recovery line; the shell still works (`hello`); summary `1 stopped, 1 failed`; `Exited(1)`; baseline restored |
| `a_permanently_failing_session_service_ends_the_boot_without_a_loop` | with `first /bin/false on-failure 1`: one start, one restart, exactly two spawns of `/bin/false`, one recovery line, `Exited(1)` |
| `an_invalid_manifest_enters_recovery_with_a_shell` | a bad policy line: the line number and the reason, the recovery messages, a working shell, exit status 1, no service registered |
| `an_unknown_program_in_the_manifest_is_rejected` | a manifest that names `/bin/ghost`: rejected with the program message, recovery shell |
| `orphaned_children_are_given_to_init_and_reaped` | `/bin/orphan-parent` ends without waiting; the child goes to init; init reaps it exactly once and the baseline is restored |

The two-boot tests write the manifest with the shell on a data disk
(`echo ... > /etc/services`, `sync`), then boot again with that disk. The
serial output interleaves the output of every process, so the tests look
for short markers and for their order, never for a complete shell line.

## Known limitations

- Services run one after the other. A long-running first service delays the
  start of the next until init has started it once, and the restarts are
  serialized.
- A service cannot ask init for a restart; there is no control interface.
- The manifest has no per-service arguments, environment or user.
- The parser is shared by the kernel tests and the userland program through
  `#[path]`; it is compiled twice and has no separate copy.

## Files changed in Phase 9

`Kernel/src/service.rs`, `Kernel/src/user/abi.rs`, `Kernel/src/user/syscall.rs`,
`Kernel/src/process/process.rs`, `Kernel/src/process/mod.rs`,
`Kernel/src/cpu/exception.rs`, `Kernel/src/user/mod.rs`,
`Kernel/src/user/programs/{mod.rs,orphan.rs}`, `userland/src/lib.rs`,
`userland/src/bin/init.rs`, `Kernel/tests/userland.rs`, this document,
`docs/userland.md`, `docs/native-abi.md`.
