//! `init` is the first program of the machine and the service supervisor.
//!
//! init reads the service manifest `/etc/services`, registers every service
//! it defines, starts them in the order of the manifest, waits for them with
//! `wait_status`, and applies the restart policy of every service:
//!
//! - `never`: a service is started once;
//! - `on-failure`: a service that exits with a non-zero status is started
//!   again, a service that exits with zero stays stopped;
//! - `always`: a service is started again after every exit.
//!
//! A service is started again at most `max-restarts` times. A service that
//! fails when that limit is used reaches terminal failure: init prints
//! `init: recovery: service <name> failed: ...` and never starts it again.
//! The other services keep running.
//!
//! The first service of the manifest is the session service (conventionally
//! the shell). When it stops or fails for the last time, init stops the
//! other services (it asks them to stop with `kill` and reaps them) and ends
//! with the status 0 when no service failed, or 1 otherwise.
//!
//! When the manifest cannot be read or is not valid, init does not guess and
//! does not start any service: it prints `init: recovery: ...`, starts one
//! shell without services and ends with the status 1 when that shell ends.
//! The machine always ends the boot, because every loop of init is bounded
//! by the restart limits of the manifest and by a hard limit on the number
//! of supervision steps.
//!
//! The parser and the policy are [`userland::service`], the same file the
//! kernel tests on the host.

#![no_std]
#![no_main]

use userland::service::{
    MANIFEST_MAX_BYTES, MANIFEST_PATH, ServiceAction, ServiceManager, ServiceState,
};
use core::fmt::Write;

use userland::{STDOUT, STDERR, errno, flags};

/// One line of output, written with a single `write` call so that no other
/// process can interleave its output into the middle of the line.
struct Line {
    bytes: [u8; 200],
    length: usize,
}

impl Write for Line {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        let space = self.bytes.len() - self.length;
        let count = text.len().min(space);
        self.bytes[self.length..self.length + count].copy_from_slice(&text.as_bytes()[..count]);
        self.length += count;
        if count < text.len() {
            return Err(core::fmt::Error);
        }
        Ok(())
    }
}

fn say_to(fd: u64, arguments: core::fmt::Arguments<'_>) {
    let mut line = Line { bytes: [0; 200], length: 0 };
    let _ = line.write_fmt(arguments);
    let _ = line.write_str("\n");
    let _ = userland::write(fd, &line.bytes[..line.length]);
}

/// Write one line to the standard output.
macro_rules! say {
    ($($argument:tt)*) => { say_to(STDOUT, format_args!($($argument)*)) };
}

/// Write one line to the standard error.
macro_rules! say_err {
    ($($argument:tt)*) => { say_to(STDERR, format_args!($($argument)*)) };
}

/// The status init ends with after a valid session.
const EXIT_OK: i32 = 0;
/// The status init ends with after a failure, and after a recovery shell.
const EXIT_FAILURE: i32 = 1;

/// The hard limit of the steps of the supervision loop. Every restart is
/// bounded by the manifest, so this limit is never reached by a correct
/// run; it only guarantees that init cannot loop forever.
const MAX_SUPERVISION_STEPS: u32 = 4096;

/// The largest manifest init reads: one byte more than the parser accepts,
/// so that a manifest that is too large is told apart from one that fills
/// the buffer exactly.
const MANIFEST_BUFFER: usize = MANIFEST_MAX_BYTES + 1;

fn user_main(_arguments: &[&str]) -> i32 {
    let mut manifest = [0u8; MANIFEST_BUFFER];
    let length = match read_manifest(&mut manifest) {
        Ok(length) => length,
        Err(error) => {
            say_err!("init: manifest: {}: {}", MANIFEST_PATH, errno::text(error));
            return recovery_shell("the service manifest could not be read");
        }
    };
    let Ok(text) = core::str::from_utf8(&manifest[..length]) else {
        say_err!("init: manifest: {}: the file is not text", MANIFEST_PATH);
        return recovery_shell("the service manifest is not text");
    };
    let table = match userland::service::parse_manifest(text, program_is_executable) {
        Ok(table) => table,
        Err(failure) => {
            if failure.line == 0 {
                say_err!("init: manifest: {}: {}", MANIFEST_PATH, failure.error.description());
            } else {
                say_err!(
                    "init: manifest: {}:{}: {}",
                    MANIFEST_PATH,
                    failure.line,
                    failure.error.description()
                );
            }
            return recovery_shell("the service manifest is not valid");
        }
    };

    let mut manager = ServiceManager::new();
    for spec in table.iter() {
        match manager.register(*spec) {
            Ok(id) => say!(
                "init: service {}: registered: program={} policy={} max-restarts={} (slot {})",
                spec.name,
                spec.program,
                spec.restart.name(),
                spec.max_restarts,
                id
            ),
            Err(error) => {
                // The parser rejects duplicates, so this cannot happen for a
                // valid manifest. It is still reported, never ignored.
                say_err!("init: service {}: cannot register: {:?}", spec.name, error);
                return recovery_shell("the service table is not usable");
            }
        }
    }

    // The first service of the manifest is the session service.
    let session = 0;
    say!(
        "init: {} service(s) in the manifest; session service: {}",
        manager.len(),
        manager.record(session).map_or("?", |record| record.spec.name)
    );

    // Start the services in the order of the manifest.
    for id in 0..manager.len() {
        start_service(&mut manager, id);
    }

    let mut steps = 0u32;
    while !session_is_over(&manager, session) {
        if let Some(id) = next_pending(&manager) {
            start_service(&mut manager, id);
        } else if manager.is_busy() {
            match userland::wait_status(0) {
                Ok((pid, status)) => child_exited(&mut manager, pid, status),
                Err(error) => {
                    say_err!("init: wait: {}", errno::text(error));
                    break;
                }
            }
        } else {
            break;
        }
        steps += 1;
        if steps >= MAX_SUPERVISION_STEPS {
            say_err!(
                "init: recovery: the supervision limit of {} steps is reached",
                MAX_SUPERVISION_STEPS
            );
            break;
        }
    }

    // The session is over: stop the services that are still running.
    stop_services(&mut manager);
    report_summary(&manager);
    if manager.is_failed() {
        EXIT_FAILURE
    } else {
        EXIT_OK
    }
}

/// Read the manifest into the buffer. Returns the number of bytes read; the
/// buffer is large enough for a manifest that is too large, which the parser
/// then rejects.
fn read_manifest(buffer: &mut [u8]) -> Result<usize, u64> {
    let fd = userland::open(MANIFEST_PATH, flags::READ)?;
    let mut length = 0;
    let result = loop {
        if length == buffer.len() {
            break Ok(length);
        }
        match userland::read(fd, &mut buffer[length..]) {
            Ok(0) => break Ok(length),
            Ok(count) => length += count,
            Err(error) => break Err(error),
        }
    };
    let _ = userland::close(fd);
    result
}

/// Whether a program names a file of the program namespace that may run.
fn program_is_executable(path: &str) -> bool {
    match userland::stat(path) {
        Ok(metadata) => metadata.is_file() && metadata.permissions & 4 != 0,
        Err(_) => false,
    }
}

/// The session service is over when it stopped or failed for the last time.
fn session_is_over(manager: &ServiceManager<'_>, session: usize) -> bool {
    matches!(
        manager.record(session).map(|record| record.state),
        Some(ServiceState::Stopped) | Some(ServiceState::Failed)
    )
}

/// The first service that waits for its next start.
fn next_pending(manager: &ServiceManager<'_>) -> Option<usize> {
    manager
        .iter()
        .find(|(_, record)| record.state == ServiceState::RestartPending)
        .map(|(id, _)| id)
}

/// Move a service to Starting and spawn its program.
fn start_service(manager: &mut ServiceManager<'_>, id: usize) {
    let action = match manager.start(id) {
        Ok(action) => action,
        Err(error) => {
            let name = manager.record(id).map_or("?", |record| record.spec.name);
            say_err!("init: service {}: cannot start: {:?}", name, error);
            return;
        }
    };
    let Some(record) = manager.record(id) else {
        return;
    };
    let name = record.spec.name;
    let program = record.spec.program;
    let restarting = action == ServiceAction::Restart;
    match userland::spawn(program, "") {
        Ok(pid) => match manager.spawned(id, pid) {
            Ok(()) => say!(
                "init: service {}: {} (pid={})",
                name,
                if restarting { "restarted" } else { "started" },
                pid
            ),
            Err(error) => {
                // The kernel returned a pid that cannot belong to this
                // service. The service does not take the pid, and the child
                // is stopped so that it does not run unsupervised.
                let _ = userland::kill(pid);
                let _ = userland::wait_status(pid);
                say_err!("init: service {}: pid {} is not usable: {:?}", name, pid, error);
                apply_spawn_failure(manager, id, errno::INVALID_ARGUMENT);
            }
        },
        Err(error) => {
            say_err!(
                "init: service {}: could not start {}: {}",
                name,
                program,
                errno::text(error)
            );
            apply_spawn_failure(manager, id, error);
        }
    }
}

/// Record a failed spawn and report what the restart policy decided.
fn apply_spawn_failure(manager: &mut ServiceManager<'_>, id: usize, error: u64) {
    let name = manager.record(id).map_or("?", |record| record.spec.name);
    match manager.spawn_failed(id, error) {
        Ok(ServiceAction::Restart) => {
            let record = manager.record(id).unwrap();
            say_err!(
                "init: service {}: the start failed; restarting ({}/{})",
                name, record.restart_count, record.spec.max_restarts
            );
        }
        Ok(ServiceAction::Failed) => {
            let record = manager.record(id).unwrap();
            say_err!(
                "init: recovery: service {} failed: the restart limit of {} is used and the start failed again; it will not start again",
                name, record.spec.max_restarts
            );
        }
        Ok(ServiceAction::None) => {
            say_err!("init: service {}: the start failed; it stays stopped", name);
        }
        Ok(ServiceAction::Start) => {}
        Err(error) => {
            say_err!("init: service {}: the failed start is not recorded: {:?}", name, error)
        }
    }
}

/// Handle the exit of a child reported by `wait_status`.
fn child_exited(manager: &mut ServiceManager<'_>, pid: u64, status: i64) {
    let Some(id) = manager.find_pid(pid) else {
        // The kernel only reports children of init, and every child of init
        // is the child of a service. A pid that no running service owns is
        // reported and ignored: it cannot change the state of a service.
        say_err!(
            "init: child pid={} exited with status {} but is not a running service; ignored",
            pid, status
        );
        return;
    };
    let name = manager.record(id).map_or("?", |record| record.spec.name);
    match manager.exited(id, pid, status) {
        Ok(ServiceAction::None) => {
            say!("init: service {} exited with status {}; it stays stopped", name, status);
        }
        Ok(ServiceAction::Restart) => {
            let record = manager.record(id).unwrap();
            say!(
                "init: service {} exited with status {}; restarting ({}/{})",
                name, status, record.restart_count, record.spec.max_restarts
            );
        }
        Ok(ServiceAction::Failed) => {
            let record = manager.record(id).unwrap();
            say!(
                "init: recovery: service {} failed: restart limit of {} reached after status {}; it will not start again",
                name, record.spec.max_restarts, status
            );
        }
        Ok(ServiceAction::Start) => {}
        Err(error) => {
            // A pid that the kernel reported for a child of init, but that
            // the service did not run with, never changes the service.
            say_err!(
                "init: service {}: the exit of pid={} is not accepted: {:?}; ignored",
                name, pid, error
            );
        }
    }
}

/// Stop the services that still run or wait for a restart.
///
/// Every service that waits for a restart is cancelled. Every running
/// service is asked to stop with `kill`; init then reaps every child it
/// still has. A service that is stopped this way is Stopped: the restart
/// policy does not apply to the shutdown of the session.
fn stop_services(manager: &mut ServiceManager<'_>) {
    for id in 0..manager.len() {
        let _ = manager.cancel(id);
    }
    // Every child of init is asked to stop: the services that still run and
    // the orphans that init inherited from a process that ended. A child
    // that has ended already cannot be killed, and the wait below reaps it.
    let me = userland::getpid();
    let mut list = [empty_process(); MAX_CHILDREN];
    let count = userland::proc_list(&mut list).unwrap_or(0).min(MAX_CHILDREN);
    for process in &list[..count] {
        if process.ppid == me && process.pid != me {
            let _ = userland::kill(process.pid);
        }
    }
    // Reap every child, the services and the orphans, until init has none.
    let mut reaped = 0u32;
    while reaped < MAX_DRAIN_STEPS {
        let Ok((pid, status)) = userland::wait_status(0) else {
            break;
        };
        reaped += 1;
        match manager.find_pid(pid) {
            Some(id) => {
                let name = manager.record(id).map_or("?", |record| record.spec.name);
                match manager.stopped(id, pid, status) {
                    Ok(()) => say!("init: service {}: stopped (status {})", name, status),
                    Err(error) => say_err!(
                        "init: service {}: stop of pid={} not recorded: {:?}",
                        name,
                        pid,
                        error
                    ),
                }
            }
            None => say!("init: orphan pid={} exited with status {}; reaped", pid, status),
        }
    }
    if reaped >= MAX_DRAIN_STEPS {
        say_err!("init: recovery: the child limit of {} is reached while stopping", MAX_DRAIN_STEPS);
    }
}

/// The largest number of children init looks at when it stops them.
const MAX_CHILDREN: usize = 16;

/// The largest number of children init reaps when the session ends.
const MAX_DRAIN_STEPS: u32 = 128;

/// A zeroed process record, used to fill the list of the process table.
fn empty_process() -> userland::Process {
    userland::Process {
        pid: 0,
        ppid: 0,
        uid: 0,
        state: 0,
        name_len: 0,
        name: [0; 31],
    }
}

/// Report the state of every service at the end of the session.
fn report_summary(manager: &ServiceManager<'_>) {
    let mut registered = 0usize;
    let mut running = 0usize;
    let mut stopped = 0usize;
    let mut failed = 0usize;
    for (_, record) in manager.iter() {
        registered += 1;
        match record.state {
            ServiceState::Running | ServiceState::Starting | ServiceState::RestartPending => {
                running += 1
            }
            ServiceState::Stopped => stopped += 1,
            ServiceState::Failed => failed += 1,
            ServiceState::Empty => {}
        }
    }
    say!(
        "init: services settled: {} registered, {} running, {} stopped, {} failed",
        registered, running, stopped, failed
    );
}

/// Start one shell without services, after the manifest could not be used.
fn recovery_shell(reason: &str) -> i32 {
    say_err!("init: recovery: {}", reason);
    say_err!("init: recovery: starting the shell without services");
    match userland::run("/bin/sh", "") {
        Ok(code) => {
            say_err!("init: recovery: the recovery shell ended with status {}", code);
            EXIT_FAILURE
        }
        Err(error) => {
            say_err!(
                "init: recovery: the recovery shell could not start: {}",
                errno::text(error)
            );
            EXIT_FAILURE
        }
    }
}

userland::program!();
