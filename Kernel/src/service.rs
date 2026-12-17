//! Service manifest and lifecycle policy for the Phase 9 init supervisor.
//!
//! This module is `core`-only and does not spawn programs or touch the
//! filesystem. It owns two things that init (the first userland program)
//! needs, and that can be tested on the host without booting QEMU:
//!
//! - [`parse_manifest`], the parser of the service manifest `/etc/services`;
//! - [`ServiceManager`], the bounded policy state of every service: identity,
//!   desired state, restart policy, restart attempts and terminal failure.
//!
//! The same file is compiled into the kernel (host tests run it as
//! `service::tests`) and into the `userland` crate (the `init` program runs
//! it), so the parser the tests exercise is the parser the machine uses.
//!
//! # The manifest format
//!
//! The manifest is a text file of at most [`MANIFEST_MAX_BYTES`] bytes. Every
//! line holds one service, or nothing:
//!
//! ```text
//! # name program restart-policy max-restarts
//! shell /bin/sh on-failure 3
//! ```
//!
//! - A line may end with `\n` or `\r\n`. The last line may omit the `\n`.
//! - A line longer than [`MAX_LINE_LENGTH`] bytes (without the line ending)
//!   is rejected. The whole manifest is rejected; no line is skipped.
//! - Leading and trailing spaces and tabs are ignored. An empty line is
//!   ignored. A line whose first non-blank character is `#` is a comment and
//!   is ignored. Comments after the fields of a line are not supported: the
//!   fifth field makes the line malformed.
//! - A service line has exactly four fields separated by spaces or tabs:
//!   1. the name: 1 to [`MAX_NAME_LENGTH`] bytes of `a-z`, `0-9`, `-` and
//!      `_`, starting with a letter or a digit;
//!   2. the program: an absolute path of at most [`MAX_PROGRAM_LENGTH`]
//!      bytes inside the program namespace [`PROGRAM_NAMESPACE`]. No
//!      component may be empty, `.` or `..`, and only `A-Z a-z 0-9 . _ -`
//!      are allowed. The caller decides whether the program exists and may
//!      be executed: the parser asks the `executable` predicate;
//!   3. the restart policy: `never`, `on-failure` or `always`;
//!   4. the restart limit: a decimal number from 0 to
//!      [`MAX_RESTARTS_LIMIT`]. Leading zeroes are allowed; a sign, a
//!      fraction or a non-digit is not.
//! - Two services with the same name are rejected.
//! - A manifest with more than [`MAX_SERVICES`] services is rejected.
//! - A manifest with no service at all is rejected with
//!   [`ManifestError::Empty`].
//! - The order of the services is the order of their lines. init starts them
//!   in that order.
//!
//! The parser allocates nothing, never panics, and rejects the whole manifest
//! on the first bad line. The error names the 1-based number of the line.
//!
//! # The lifecycle
//!
//! A service moves through these states:
//!
//! ```text
//! Stopped --start--> Starting --spawned--> Running --exit--> Stopped
//!                        |                     |
//!                        |                     +--failure, attempts left--> RestartPending --start--> Starting
//!                        |                     +--failure, attempts used--> Failed
//!                        +--spawn failed------+
//! ```
//!
//! `Failed` is terminal: a failed service is never started again. The
//! supervisor of init reports it and enters its recovery state.

#![allow(dead_code)]

/// The number of services the manager holds.
pub const MAX_SERVICES: usize = 8;

/// The longest line of the manifest, without its line ending.
pub const MAX_LINE_LENGTH: usize = 128;

/// The longest service name.
pub const MAX_NAME_LENGTH: usize = 16;

/// The longest program path.
pub const MAX_PROGRAM_LENGTH: usize = 64;

/// The largest restart limit a line may ask for.
pub const MAX_RESTARTS_LIMIT: u8 = 10;

/// The path of the manifest.
pub const MANIFEST_PATH: &str = "/etc/services";

/// The largest manifest the parser accepts.
pub const MANIFEST_MAX_BYTES: usize = 1024;

/// The directory that holds the programs a service may name.
pub const PROGRAM_NAMESPACE: &str = "/bin/";

/// The restart policy of a service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestartPolicy {
    /// The service is never started again, whatever its exit status.
    Never,
    /// The service is started again when it exits with a non-zero status.
    OnFailure,
    /// The service is started again after every exit.
    Always,
}

impl RestartPolicy {
    /// The policy a manifest field names.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "never" => Some(RestartPolicy::Never),
            "on-failure" => Some(RestartPolicy::OnFailure),
            "always" => Some(RestartPolicy::Always),
            _ => None,
        }
    }

    /// The text of the policy in a manifest.
    pub const fn name(self) -> &'static str {
        match self {
            RestartPolicy::Never => "never",
            RestartPolicy::OnFailure => "on-failure",
            RestartPolicy::Always => "always",
        }
    }

    /// Whether the service has to be started again after the exit status.
    pub const fn restarts(self, success: bool) -> bool {
        match self {
            RestartPolicy::Never => false,
            RestartPolicy::OnFailure => !success,
            RestartPolicy::Always => true,
        }
    }
}

/// The definition of one service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServiceSpec<'a> {
    /// The name that identifies the service.
    pub name: &'a str,
    /// The program of the service, an absolute path in the program namespace.
    pub program: &'a str,
    /// When the supervisor starts the service again.
    pub restart: RestartPolicy,
    /// How many times the supervisor starts the service again at most.
    pub max_restarts: u8,
}

/// Why a manifest line, or a manifest, was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManifestError {
    /// The manifest holds no service.
    Empty,
    /// The manifest is larger than [`MANIFEST_MAX_BYTES`].
    TooLarge,
    /// A line is longer than [`MAX_LINE_LENGTH`].
    LineTooLong,
    /// A line does not have exactly four fields.
    FieldCount,
    /// The name is empty, too long or holds a forbidden character.
    InvalidName,
    /// The program is not an absolute path in the program namespace.
    InvalidProgram,
    /// The restart policy is not one of the three policies.
    UnknownPolicy,
    /// The restart limit is not a decimal number from 0 to [`MAX_RESTARTS_LIMIT`].
    InvalidRestartCount,
    /// The manifest already defines a service with that name.
    DuplicateService,
    /// The manifest defines more than [`MAX_SERVICES`] services.
    TooManyServices,
    /// The program does not exist or cannot be executed.
    UnknownProgram,
}

impl ManifestError {
    /// The text of the error, used in the diagnostics of init.
    pub const fn description(self) -> &'static str {
        match self {
            ManifestError::Empty => "the manifest defines no service",
            ManifestError::TooLarge => "the manifest is too large",
            ManifestError::LineTooLong => "the line is too long",
            ManifestError::FieldCount => "the line does not have four fields: name program policy max-restarts",
            ManifestError::InvalidName => "the service name is not valid",
            ManifestError::InvalidProgram => "the program is not an absolute path in /bin",
            ManifestError::UnknownPolicy => "the restart policy is not never, on-failure or always",
            ManifestError::InvalidRestartCount => "the restart limit is not a number from 0 to 10",
            ManifestError::DuplicateService => "the service is defined twice",
            ManifestError::TooManyServices => "the manifest defines too many services",
            ManifestError::UnknownProgram => "the program does not exist or cannot be executed",
        }
    }
}

/// A rejected manifest, with the line that was rejected (1-based).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ManifestErrorAt {
    /// The 1-based number of the line; 0 when the error is not about a line.
    pub line: usize,
    /// The error.
    pub error: ManifestError,
}

/// The services of a manifest, in the order of their lines.
#[derive(Debug, Clone, Copy)]
pub struct ServiceTable<'a> {
    specs: [Option<ServiceSpec<'a>>; MAX_SERVICES],
    len: usize,
}

impl<'a> ServiceTable<'a> {
    /// An empty table.
    pub const fn empty() -> Self {
        Self {
            specs: [None; MAX_SERVICES],
            len: 0,
        }
    }

    /// The number of services.
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Whether the table holds no service.
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The service at an index, in manifest order.
    pub fn get(&self, index: usize) -> Option<&ServiceSpec<'a>> {
        self.specs.get(index).and_then(Option::as_ref)
    }

    /// The services, in manifest order.
    pub fn iter(&self) -> impl Iterator<Item = &ServiceSpec<'a>> + '_ {
        self.specs[..self.len].iter().filter_map(Option::as_ref)
    }

    /// Whether a service with the name is in the table.
    pub fn contains(&self, name: &str) -> bool {
        self.iter().any(|spec| spec.name == name)
    }

    /// Add a service at the end. Fails when the table is full or the name
    /// is already there.
    pub fn push(&mut self, spec: ServiceSpec<'a>) -> Result<(), ManifestError> {
        if self.contains(spec.name) {
            return Err(ManifestError::DuplicateService);
        }
        if self.len >= MAX_SERVICES {
            return Err(ManifestError::TooManyServices);
        }
        self.specs[self.len] = Some(spec);
        self.len += 1;
        Ok(())
    }
}

impl Default for ServiceTable<'_> {
    fn default() -> Self {
        Self::empty()
    }
}

impl PartialEq for ServiceTable<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.len == other.len && self.iter().zip(other.iter()).all(|(a, b)| a == b)
    }
}

impl Eq for ServiceTable<'_> {}

/// Whether a byte may appear in a service name.
const fn is_name_byte(byte: u8) -> bool {
    byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-' || byte == b'_'
}

/// Whether a byte may appear in a program path.
const fn is_program_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'.' || byte == b'_' || byte == b'-'
}

/// Validate a service name.
pub fn validate_name(name: &str) -> Result<(), ManifestError> {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > MAX_NAME_LENGTH {
        return Err(ManifestError::InvalidName);
    }
    if !bytes[0].is_ascii_alphanumeric() {
        return Err(ManifestError::InvalidName);
    }
    if !bytes.iter().all(|byte| is_name_byte(*byte)) {
        return Err(ManifestError::InvalidName);
    }
    Ok(())
}

/// Validate a program path: absolute, inside the program namespace, without
/// `.`, `..` or empty components.
pub fn validate_program(program: &str) -> Result<(), ManifestError> {
    if program.len() > MAX_PROGRAM_LENGTH || !program.starts_with(PROGRAM_NAMESPACE) {
        return Err(ManifestError::InvalidProgram);
    }
    let rest = &program[PROGRAM_NAMESPACE.len()..];
    if rest.is_empty() || rest.ends_with('/') {
        return Err(ManifestError::InvalidProgram);
    }
    for component in rest.split('/') {
        if component.is_empty() || component == "." || component == ".." {
            return Err(ManifestError::InvalidProgram);
        }
        if !component.bytes().all(is_program_byte) {
            return Err(ManifestError::InvalidProgram);
        }
    }
    Ok(())
}

/// Parse a restart limit: decimal digits only, at most [`MAX_RESTARTS_LIMIT`].
pub fn parse_restart_limit(text: &str) -> Result<u8, ManifestError> {
    let bytes = text.as_bytes();
    if bytes.is_empty() || bytes.len() > 3 {
        return Err(ManifestError::InvalidRestartCount);
    }
    let mut value: u16 = 0;
    for byte in bytes {
        if !byte.is_ascii_digit() {
            return Err(ManifestError::InvalidRestartCount);
        }
        // At most three digits, so the value cannot overflow.
        value = value * 10 + u16::from(byte - b'0');
    }
    if value > u16::from(MAX_RESTARTS_LIMIT) {
        return Err(ManifestError::InvalidRestartCount);
    }
    Ok(value as u8)
}

/// Parse one manifest line into a spec.
///
/// `line` is the line without its line ending. The result borrows from it.
pub fn parse_line(line: &str) -> Result<ServiceSpec<'_>, ManifestError> {
    if line.len() > MAX_LINE_LENGTH {
        return Err(ManifestError::LineTooLong);
    }
    let mut fields = [""; 4];
    let mut count = 0;
    for field in line.split([' ', '\t']) {
        if field.is_empty() {
            continue;
        }
        if count < fields.len() {
            fields[count] = field;
        }
        count += 1;
    }
    if count != fields.len() {
        return Err(ManifestError::FieldCount);
    }
    validate_name(fields[0])?;
    validate_program(fields[1])?;
    let restart = RestartPolicy::parse(fields[2]).ok_or(ManifestError::UnknownPolicy)?;
    let max_restarts = parse_restart_limit(fields[3])?;
    Ok(ServiceSpec {
        name: fields[0],
        program: fields[1],
        restart,
        max_restarts,
    })
}

/// Parse a service manifest.
///
/// `executable` decides whether a program path names a program that may be
/// run. It is a separate step so that the parser itself needs no
/// filesystem. `text` is the whole manifest; the result borrows from it.
pub fn parse_manifest<'a>(
    text: &'a str,
    executable: impl Fn(&str) -> bool,
) -> Result<ServiceTable<'a>, ManifestErrorAt> {
    if text.len() > MANIFEST_MAX_BYTES {
        return Err(ManifestErrorAt {
            line: 0,
            error: ManifestError::TooLarge,
        });
    }
    let mut table = ServiceTable::empty();
    for (index, raw) in text.split('\n').enumerate() {
        let number = index + 1;
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        let line = line.trim_matches([' ', '\t']);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let spec = match parse_line(line) {
            Ok(spec) => spec,
            Err(error) => return Err(ManifestErrorAt { line: number, error }),
        };
        if let Err(error) = table.push(spec) {
            return Err(ManifestErrorAt { line: number, error });
        }
        if !executable(spec.program) {
            return Err(ManifestErrorAt {
                line: number,
                error: ManifestError::UnknownProgram,
            });
        }
    }
    if table.is_empty() {
        return Err(ManifestErrorAt {
            line: 0,
            error: ManifestError::Empty,
        });
    }
    Ok(table)
}

/// The state of a service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceState {
    /// The slot holds no service.
    Empty,
    /// The service is not running and is not going to be started.
    Stopped,
    /// The supervisor is about to spawn the program.
    Starting,
    /// The program runs with the recorded pid.
    Running,
    /// The service failed and waits for its next start.
    RestartPending,
    /// The service failed for the last time. Terminal.
    Failed,
}

impl ServiceState {
    /// The text of the state, used in the diagnostics.
    pub const fn name(self) -> &'static str {
        match self {
            ServiceState::Empty => "empty",
            ServiceState::Stopped => "stopped",
            ServiceState::Starting => "starting",
            ServiceState::Running => "running",
            ServiceState::RestartPending => "restart-pending",
            ServiceState::Failed => "failed",
        }
    }
}

/// What the supervisor has to do after the manager changed a service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceAction {
    /// Nothing to do.
    None,
    /// Start the program for the first time.
    Start,
    /// Start the program again after a failure.
    Restart,
    /// The restart limit is used: report the failure and recover.
    Failed,
}

/// The state of one service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServiceRecord<'a> {
    /// The definition of the service.
    pub spec: ServiceSpec<'a>,
    /// The current state.
    pub state: ServiceState,
    /// The pid of the running program.
    pub pid: Option<u64>,
    /// The number of times the supervisor started the program again.
    pub restart_count: u8,
    /// The exit status of the last run; a negative value is a spawn failure.
    pub last_exit: Option<i64>,
}

/// The service table of the supervisor.
#[derive(Debug, Clone, Copy)]
pub struct ServiceManager<'a> {
    records: [Option<ServiceRecord<'a>>; MAX_SERVICES],
}

impl<'a> ServiceManager<'a> {
    /// An empty manager.
    pub const fn new() -> Self {
        Self {
            records: [None; MAX_SERVICES],
        }
    }

    /// Register a service. Services keep the order of registration.
    pub fn register(&mut self, spec: ServiceSpec<'a>) -> Result<usize, RegisterError> {
        if self.find(spec.name).is_some() {
            return Err(RegisterError::Duplicate);
        }
        let Some(slot) = self.records.iter().position(Option::is_none) else {
            return Err(RegisterError::Capacity);
        };
        self.records[slot] = Some(ServiceRecord {
            spec,
            state: ServiceState::Stopped,
            pid: None,
            restart_count: 0,
            last_exit: None,
        });
        Ok(slot)
    }

    /// The slot of the service with the name.
    pub fn find(&self, name: &str) -> Option<usize> {
        self.records
            .iter()
            .position(|record| record.is_some_and(|record| record.spec.name == name))
    }

    /// The slot of the running service with the pid.
    pub fn find_pid(&self, pid: u64) -> Option<usize> {
        if pid == 0 {
            return None;
        }
        self.records.iter().position(|record| {
            record.is_some_and(|record| {
                record.state == ServiceState::Running && record.pid == Some(pid)
            })
        })
    }

    /// The record of a slot.
    pub fn record(&self, id: usize) -> Option<ServiceRecord<'a>> {
        self.records.get(id).and_then(|record| *record)
    }

    /// The records with their slots, in registration order.
    pub fn iter(&self) -> impl Iterator<Item = (usize, ServiceRecord<'a>)> + '_ {
        self.records
            .iter()
            .enumerate()
            .filter_map(|(id, record)| record.map(|record| (id, record)))
    }

    /// The number of registered services.
    pub fn len(&self) -> usize {
        self.records.iter().filter(|record| record.is_some()).count()
    }

    /// Whether the manager holds no service.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Whether a service is Starting or Running.
    pub fn is_busy(&self) -> bool {
        self.iter()
            .any(|(_, record)| matches!(record.state, ServiceState::Starting | ServiceState::Running))
    }

    /// Whether a service waits for its next start.
    pub fn is_pending(&self) -> bool {
        self.iter().any(|(_, record)| record.state == ServiceState::RestartPending)
    }

    /// Whether a service reached terminal failure.
    pub fn is_failed(&self) -> bool {
        self.iter().any(|(_, record)| record.state == ServiceState::Failed)
    }

    /// Whether no service is running and none waits for a start.
    pub fn is_settled(&self) -> bool {
        !self.is_busy() && !self.is_pending()
    }

    /// Move a service from Stopped or RestartPending to Starting. Returns
    /// the action the supervisor has to take.
    pub fn start(&mut self, id: usize) -> Result<ServiceAction, LifecycleError> {
        let record = self.get_mut(id)?;
        match record.state {
            ServiceState::Stopped => {
                record.state = ServiceState::Starting;
                Ok(ServiceAction::Start)
            }
            ServiceState::RestartPending => {
                record.state = ServiceState::Starting;
                Ok(ServiceAction::Restart)
            }
            ServiceState::Failed => Err(LifecycleError::Failed),
            ServiceState::Starting | ServiceState::Running => Err(LifecycleError::AlreadyRunning),
            ServiceState::Empty => Err(LifecycleError::Invalid),
        }
    }

    /// Record the pid of the program that was spawned for a Starting service.
    ///
    /// A pid of zero is invalid, a service that is not Starting cannot get a
    /// pid, a Starting service that already has one cannot get another, and
    /// a pid that another running service holds is rejected.
    pub fn spawned(&mut self, id: usize, pid: u64) -> Result<(), LifecycleError> {
        if pid == 0 {
            return Err(LifecycleError::Invalid);
        }
        if self.find_pid(pid).is_some() {
            return Err(LifecycleError::PidInUse);
        }
        let record = self.get_mut(id)?;
        if record.state != ServiceState::Starting || record.pid.is_some() {
            return Err(LifecycleError::NotStarting);
        }
        record.pid = Some(pid);
        record.state = ServiceState::Running;
        Ok(())
    }

    /// Record that the program of a Starting service could not be spawned.
    /// The failure goes through the restart policy, the way an exit with a
    /// non-zero status does. `error` is the error number of the spawn.
    pub fn spawn_failed(&mut self, id: usize, error: u64) -> Result<ServiceAction, LifecycleError> {
        let record = self.get_mut(id)?;
        if record.state != ServiceState::Starting || record.pid.is_some() {
            return Err(LifecycleError::NotStarting);
        }
        let status = -(error.min(i64::MAX as u64) as i64);
        record.last_exit = Some(status);
        Ok(Self::apply_policy(record, false))
    }

    /// Record the exit of the program of a Running service. The pid has to
    /// be the pid the service runs with.
    pub fn exited(
        &mut self,
        id: usize,
        pid: u64,
        status: i64,
    ) -> Result<ServiceAction, LifecycleError> {
        let record = self.get_mut(id)?;
        if record.state != ServiceState::Running || record.pid != Some(pid) {
            return Err(LifecycleError::PidMismatch);
        }
        record.pid = None;
        record.last_exit = Some(status);
        Ok(Self::apply_policy(record, status == 0))
    }

    /// Record that a Running service was stopped by the supervisor. The
    /// restart policy does not apply: the service becomes Stopped.
    pub fn stopped(&mut self, id: usize, pid: u64, status: i64) -> Result<(), LifecycleError> {
        let record = self.get_mut(id)?;
        if record.state != ServiceState::Running || record.pid != Some(pid) {
            return Err(LifecycleError::PidMismatch);
        }
        record.pid = None;
        record.last_exit = Some(status);
        record.state = ServiceState::Stopped;
        Ok(())
    }

    /// Cancel a service that waits for its next start: it becomes Stopped.
    /// Any other state is left as it is.
    pub fn cancel(&mut self, id: usize) -> Result<(), LifecycleError> {
        let record = self.get_mut(id)?;
        if record.state == ServiceState::RestartPending {
            record.state = ServiceState::Stopped;
        }
        Ok(())
    }

    /// The action for a failure: restart while attempts are left, otherwise
    /// terminal failure.
    fn apply_policy(record: &mut ServiceRecord<'a>, success: bool) -> ServiceAction {
        if !record.spec.restart.restarts(success) {
            record.state = ServiceState::Stopped;
            return ServiceAction::None;
        }
        if record.restart_count >= record.spec.max_restarts {
            record.state = ServiceState::Failed;
            return ServiceAction::Failed;
        }
        record.restart_count += 1;
        record.state = ServiceState::RestartPending;
        ServiceAction::Restart
    }

    fn get_mut(&mut self, id: usize) -> Result<&mut ServiceRecord<'a>, LifecycleError> {
        self.records
            .get_mut(id)
            .and_then(Option::as_mut)
            .ok_or(LifecycleError::UnknownService)
    }
}

impl Default for ServiceManager<'_> {
    fn default() -> Self {
        Self::new()
    }
}

/// Why a service could not be registered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegisterError {
    /// A service with the name is already registered.
    Duplicate,
    /// The manager has no free slot.
    Capacity,
}

/// Why a lifecycle transition was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LifecycleError {
    /// The slot holds no service.
    UnknownService,
    /// The arguments of the transition are not valid.
    Invalid,
    /// The service failed for the last time.
    Failed,
    /// The service is already Starting or Running.
    AlreadyRunning,
    /// The service is not Starting, or already has a pid.
    NotStarting,
    /// The pid is not the pid of the running service.
    PidMismatch,
    /// Another running service holds the pid.
    PidInUse,
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORKER: ServiceSpec<'static> = ServiceSpec {
        name: "worker",
        program: "/bin/worker",
        restart: RestartPolicy::OnFailure,
        max_restarts: 2,
    };

    /// Every program in the program namespace exists in these tests.
    fn any_program(path: &str) -> bool {
        path.starts_with(PROGRAM_NAMESPACE)
    }

    fn parse(text: &str) -> Result<ServiceTable<'_>, ManifestErrorAt> {
        parse_manifest(text, any_program)
    }

    fn line_error(text: &str, line: usize, error: ManifestError) {
        assert_eq!(
            parse(text),
            Err(ManifestErrorAt { line, error }),
            "manifest {:?}",
            text
        );
    }

    // ------------------------------------------------------------ parser

    #[test]
    fn empty_manifest_is_rejected() {
        assert_eq!(parse(""), Err(ManifestErrorAt { line: 0, error: ManifestError::Empty }));
        assert_eq!(
            parse("\n\n  \n"),
            Err(ManifestErrorAt { line: 0, error: ManifestError::Empty })
        );
    }

    #[test]
    fn comments_only_manifest_is_empty() {
        line_error(
            "# a manifest\n# shell /bin/sh on-failure 3\n   # indented\n",
            0,
            ManifestError::Empty,
        );
    }

    #[test]
    fn one_valid_service_is_parsed() {
        let table = parse("# the shell\nshell /bin/sh on-failure 3\n").unwrap();
        assert_eq!(table.len(), 1);
        assert!(!table.is_empty());
        assert_eq!(
            table.get(0),
            Some(&ServiceSpec {
                name: "shell",
                program: "/bin/sh",
                restart: RestartPolicy::OnFailure,
                max_restarts: 3,
            })
        );
    }

    #[test]
    fn several_valid_services_keep_the_order_of_the_lines() {
        let table = parse(
            "first /bin/true never 0\n\n  # middle\nsecond\t/bin/false  always  2 \r\nthird /bin/sh on-failure 10",
        )
        .unwrap();
        let names: [&str; 3] = ["first", "second", "third"];
        for (index, spec) in table.iter().enumerate() {
            assert_eq!(spec.name, names[index]);
        }
        assert_eq!(table.len(), 3);
        assert_eq!(table.get(1).unwrap().max_restarts, 2);
        assert_eq!(table.get(1).unwrap().restart, RestartPolicy::Always);
        assert_eq!(table.get(2).unwrap().max_restarts, 10);
        assert_eq!(table.get(3), None);
        assert!(table.contains("third"));
        assert!(!table.contains("fourth"));
    }

    #[test]
    fn blank_lines_and_crlf_line_endings_are_accepted() {
        let table = parse("\r\n# comment\r\n\r\nshell /bin/sh never 0\r\n").unwrap();
        assert_eq!(table.len(), 1);
    }

    #[test]
    fn malformed_field_counts_are_rejected() {
        line_error("shell /bin/sh on-failure", 1, ManifestError::FieldCount);
        line_error("shell /bin/sh on-failure 3 extra", 1, ManifestError::FieldCount);
        line_error("shell /bin/sh on-failure 3 # comment", 1, ManifestError::FieldCount);
        line_error("shell", 1, ManifestError::FieldCount);
        line_error("# comment\nshell /bin/sh", 2, ManifestError::FieldCount);
    }

    #[test]
    fn invalid_names_are_rejected() {
        for name in [
            "Shell", "_leading", "-leading", "has.dot", "has/slash", "naïve",
        ] {
            line_error(&format!("{name} /bin/sh never 0"), 1, ManifestError::InvalidName);
        }
        line_error(
            &format!("{} /bin/sh never 0", "a".repeat(MAX_NAME_LENGTH + 1)),
            1,
            ManifestError::InvalidName,
        );
        assert!(parse(&format!("{} /bin/sh never 0", "a".repeat(MAX_NAME_LENGTH))).is_ok());
        assert!(parse("9lives /bin/sh never 0").is_ok());
        assert!(parse("a_b-c9 /bin/sh never 0").is_ok());
    }

    #[test]
    fn programs_outside_the_program_namespace_are_rejected() {
        for program in [
            "/init",
            "/etc/sh",
            "bin/sh",
            "sh",
            "/bin/",
            "/bin/../bin/sh",
            "/bin/./sh",
            "/bin//sh",
            "/bin/sh/",
            "/bin/naïve",
            "/binsh",
        ] {
            line_error(&format!("shell {program} never 0"), 1, ManifestError::InvalidProgram);
        }
        line_error(
            &format!("shell /bin/{} never 0", "a".repeat(MAX_PROGRAM_LENGTH)),
            1,
            ManifestError::InvalidProgram,
        );
        assert!(parse(&format!("shell /bin/{} never 0", "a".repeat(MAX_PROGRAM_LENGTH - 5))).is_ok());
        assert!(parse("shell /bin/lib/helper-1.2_x never 0").is_ok());
    }

    #[test]
    fn unknown_restart_policies_are_rejected() {
        for policy in ["onfail", "on_failure", "OnFailure", "restart", "never-restart"] {
            line_error(&format!("shell /bin/sh {policy} 0"), 1, ManifestError::UnknownPolicy);
        }
        for policy in ["never", "on-failure", "always"] {
            assert!(parse(&format!("shell /bin/sh {policy} 0")).is_ok());
        }
    }

    #[test]
    fn invalid_restart_counts_are_rejected() {
        for count in ["-1", "+1", "1.0", "one", "11", "255", "1000", "00011", "0x1", "1a"] {
            line_error(
                &format!("shell /bin/sh never {count}"),
                1,
                ManifestError::InvalidRestartCount,
            );
        }
        for count in ["0", "00", "1", "10", "007"] {
            assert!(parse(&format!("shell /bin/sh never {count}")).is_ok(), "count {:?}", count);
        }
        assert_eq!(parse_restart_limit("007"), Ok(7));
        assert_eq!(parse_restart_limit("10"), Ok(MAX_RESTARTS_LIMIT));
        assert_eq!(parse_restart_limit("11"), Err(ManifestError::InvalidRestartCount));
        assert_eq!(parse_restart_limit("99999999999999999999"), Err(ManifestError::InvalidRestartCount));
    }

    #[test]
    fn duplicate_services_are_rejected() {
        line_error(
            "shell /bin/sh never 0\nother /bin/true never 0\nshell /bin/true never 0",
            3,
            ManifestError::DuplicateService,
        );
    }

    #[test]
    fn too_many_services_are_rejected() {
        let mut text = String::new();
        for index in 0..MAX_SERVICES {
            text.push_str(&format!("s{index} /bin/true never 0\n"));
        }
        assert_eq!(parse(&text).unwrap().len(), MAX_SERVICES);
        text.push_str("one-too-many /bin/true never 0\n");
        line_error(&text, MAX_SERVICES + 1, ManifestError::TooManyServices);
    }

    #[test]
    fn overlong_lines_are_rejected() {
        let long_name = "a".repeat(MAX_LINE_LENGTH);
        line_error(&format!("{long_name} /bin/sh never 0"), 1, ManifestError::LineTooLong);
        // A line of exactly the maximum length is not rejected for its
        // length: its name is too long instead.
        let name = "a".repeat(MAX_LINE_LENGTH - " /bin/sh never 0".len());
        let text = format!("{name} /bin/sh never 0");
        assert_eq!(text.len(), MAX_LINE_LENGTH);
        assert_eq!(
            parse(&text),
            Err(ManifestErrorAt { line: 1, error: ManifestError::InvalidName })
        );
    }

    #[test]
    fn unknown_programs_are_rejected() {
        let only_true = |path: &str| path == "/bin/true";
        assert_eq!(
            parse_manifest("shell /bin/true never 0\nbad /bin/false never 0\n", only_true),
            Err(ManifestErrorAt { line: 2, error: ManifestError::UnknownProgram })
        );
    }

    #[test]
    fn too_large_manifests_are_rejected() {
        let text = "#".to_string() + &"a".repeat(MANIFEST_MAX_BYTES);
        assert_eq!(parse(&text), Err(ManifestErrorAt { line: 0, error: ManifestError::TooLarge }));
    }

    #[test]
    fn arbitrary_bytes_never_panic_the_parser() {
        // Every byte value in every position of a line: accepted or
        // rejected, never a panic.
        for byte in 0u8..=255 {
            let mut line = *b"a /bin/ a never 0";
            for position in 0..line.len() {
                let saved = line[position];
                line[position] = byte;
                if let Ok(text) = core::str::from_utf8(&line) {
                    let _ = parse(text);
                    let _ = parse_manifest(text, |_| true);
                }
                line[position] = saved;
            }
        }
        // Pseudo-random combinations of the bytes of the grammar.
        const ALPHABET: &[u8] = b" \t\n\r#/.-_abcxyz0129";
        let mut seed = 0x2545_f491_4f6c_dd1d_u64;
        for _ in 0..2000 {
            let mut buffer = [0u8; 64];
            for slot in buffer.iter_mut() {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                *slot = ALPHABET[(seed >> 33) as usize % ALPHABET.len()];
            }
            let text = core::str::from_utf8(&buffer).unwrap();
            let _ = parse(text);
        }
        // A long line of a single byte value.
        for byte in 0u8..=127 {
            let text: String = core::iter::repeat_n(byte as char, 200).collect();
            let _ = parse(&text);
        }
    }

    #[test]
    fn table_push_bounds_the_service_count() {
        let mut table = ServiceTable::empty();
        let names = ["a", "b", "c", "d", "e", "f", "g", "h"];
        for name in names {
            assert_eq!(table.push(ServiceSpec { name, ..WORKER }), Ok(()));
        }
        assert_eq!(
            table.push(ServiceSpec { name: "i", ..WORKER }),
            Err(ManifestError::TooManyServices)
        );
        assert_eq!(
            table.push(ServiceSpec { name: "a", ..WORKER }),
            Err(ManifestError::DuplicateService)
        );
        assert_eq!(ServiceTable::default().len(), 0);
    }

    // ----------------------------------------------------------- manager

    #[test]
    fn registration_rejects_duplicates_and_capacity() {
        let mut manager = ServiceManager::new();
        assert_eq!(manager.register(WORKER), Ok(0));
        assert_eq!(manager.register(WORKER), Err(RegisterError::Duplicate));
        let names = ["one", "two", "three", "four", "five", "six", "seven"];
        for (index, name) in names.into_iter().enumerate() {
            assert_eq!(manager.register(ServiceSpec { name, ..WORKER }), Ok(index + 1));
        }
        assert_eq!(
            manager.register(ServiceSpec { name: "overflow", ..WORKER }),
            Err(RegisterError::Capacity)
        );
        assert_eq!(manager.len(), MAX_SERVICES);
        assert!(!manager.is_empty());
        assert_eq!(manager.find("seven"), Some(7));
        assert_eq!(manager.find("nope"), None);
    }

    #[test]
    fn lifecycle_requires_start_then_spawn() {
        let mut manager = ServiceManager::new();
        let id = manager.register(WORKER).unwrap();
        assert_eq!(manager.spawned(id, 7), Err(LifecycleError::NotStarting));
        assert_eq!(manager.start(id), Ok(ServiceAction::Start));
        assert_eq!(manager.start(id), Err(LifecycleError::AlreadyRunning));
        assert!(manager.is_busy());
        assert_eq!(manager.spawned(id, 7), Ok(()));
        assert_eq!(manager.record(id).unwrap().state, ServiceState::Running);
        assert_eq!(manager.find_pid(7), Some(id));
        assert_eq!(manager.find_pid(8), None);
    }

    #[test]
    fn duplicate_spawn_is_rejected() {
        let mut manager = ServiceManager::new();
        let id = manager.register(WORKER).unwrap();
        manager.start(id).unwrap();
        manager.spawned(id, 7).unwrap();
        assert_eq!(manager.spawned(id, 8), Err(LifecycleError::NotStarting));
        assert_eq!(manager.record(id).unwrap().pid, Some(7));
    }

    #[test]
    fn a_service_cannot_claim_another_services_pid() {
        let mut manager = ServiceManager::new();
        let first = manager.register(WORKER).unwrap();
        let second = manager.register(ServiceSpec { name: "second", ..WORKER }).unwrap();
        manager.start(first).unwrap();
        manager.spawned(first, 7).unwrap();
        manager.start(second).unwrap();
        assert_eq!(manager.spawned(second, 7), Err(LifecycleError::PidInUse));
        assert_eq!(manager.record(second).unwrap().state, ServiceState::Starting);
        assert_eq!(manager.spawned(second, 8), Ok(()));
    }

    #[test]
    fn pid_mismatch_cannot_change_service_state() {
        let mut manager = ServiceManager::new();
        let id = manager.register(WORKER).unwrap();
        manager.start(id).unwrap();
        manager.spawned(id, 7).unwrap();
        assert_eq!(manager.exited(id, 8, 1), Err(LifecycleError::PidMismatch));
        assert_eq!(manager.exited(id, 0, 1), Err(LifecycleError::PidMismatch));
        let record = manager.record(id).unwrap();
        assert_eq!(record.state, ServiceState::Running);
        assert_eq!(record.pid, Some(7));
        assert_eq!(record.restart_count, 0);
        assert_eq!(manager.find_pid(8), None);
    }

    #[test]
    fn unknown_and_empty_slots_are_rejected() {
        let mut manager: ServiceManager<'static> = ServiceManager::new();
        assert_eq!(manager.start(0), Err(LifecycleError::UnknownService));
        assert_eq!(manager.start(MAX_SERVICES), Err(LifecycleError::UnknownService));
        assert_eq!(manager.exited(3, 1, 0), Err(LifecycleError::UnknownService));
        assert_eq!(manager.find_pid(0), None);
        assert!(manager.is_empty());
        assert!(manager.is_settled());
        assert_eq!(ServiceState::Empty.name(), "empty");
    }

    #[test]
    fn on_failure_restarts_with_a_bounded_attempt_count() {
        let mut manager = ServiceManager::new();
        let id = manager.register(WORKER).unwrap();
        manager.start(id).unwrap();
        manager.spawned(id, 7).unwrap();
        assert_eq!(manager.exited(id, 7, 1), Ok(ServiceAction::Restart));
        assert_eq!(manager.record(id).unwrap().restart_count, 1);
        assert!(manager.is_pending());
        assert_eq!(manager.start(id), Ok(ServiceAction::Restart));
        manager.spawned(id, 8).unwrap();
        assert_eq!(manager.exited(id, 8, 1), Ok(ServiceAction::Restart));
        manager.start(id).unwrap();
        manager.spawned(id, 9).unwrap();
        assert_eq!(manager.exited(id, 9, 1), Ok(ServiceAction::Failed));
        let record = manager.record(id).unwrap();
        assert_eq!(record.state, ServiceState::Failed);
        assert_eq!(record.restart_count, 2);
        assert_eq!(record.last_exit, Some(1));
        assert_eq!(manager.start(id), Err(LifecycleError::Failed));
        assert!(manager.is_failed());
        assert!(manager.is_settled());
    }

    #[test]
    fn successful_on_failure_service_stops_without_restart() {
        let mut manager = ServiceManager::new();
        let id = manager.register(WORKER).unwrap();
        manager.start(id).unwrap();
        manager.spawned(id, 4).unwrap();
        assert_eq!(manager.exited(id, 4, 0), Ok(ServiceAction::None));
        let record = manager.record(id).unwrap();
        assert_eq!(record.state, ServiceState::Stopped);
        assert_eq!(record.pid, None);
        assert_eq!(record.restart_count, 0);
        assert_eq!(manager.start(id), Ok(ServiceAction::Start));
    }

    #[test]
    fn restart_limit_of_zero_fails_at_the_first_failure() {
        let mut manager = ServiceManager::new();
        let id = manager.register(ServiceSpec { max_restarts: 0, ..WORKER }).unwrap();
        manager.start(id).unwrap();
        manager.spawned(id, 4).unwrap();
        assert_eq!(manager.exited(id, 4, 1), Ok(ServiceAction::Failed));
        assert_eq!(manager.record(id).unwrap().restart_count, 0);
    }

    #[test]
    fn never_policy_never_restarts() {
        let mut manager = ServiceManager::new();
        let id = manager
            .register(ServiceSpec { restart: RestartPolicy::Never, max_restarts: 5, ..WORKER })
            .unwrap();
        manager.start(id).unwrap();
        manager.spawned(id, 4).unwrap();
        assert_eq!(manager.exited(id, 4, 1), Ok(ServiceAction::None));
        assert_eq!(manager.record(id).unwrap().state, ServiceState::Stopped);
        assert!(!RestartPolicy::Never.restarts(false));
        assert!(RestartPolicy::Always.restarts(true));
        assert!(RestartPolicy::OnFailure.restarts(false));
        assert!(!RestartPolicy::OnFailure.restarts(true));
        assert_eq!(RestartPolicy::OnFailure.name(), "on-failure");
    }

    #[test]
    fn always_policy_restarts_after_success_and_is_bounded() {
        let mut manager = ServiceManager::new();
        let id = manager
            .register(ServiceSpec { restart: RestartPolicy::Always, max_restarts: 1, ..WORKER })
            .unwrap();
        manager.start(id).unwrap();
        manager.spawned(id, 4).unwrap();
        assert_eq!(manager.exited(id, 4, 0), Ok(ServiceAction::Restart));
        manager.start(id).unwrap();
        manager.spawned(id, 5).unwrap();
        assert_eq!(manager.exited(id, 5, 0), Ok(ServiceAction::Failed));
    }

    #[test]
    fn spawn_failures_use_the_restart_policy() {
        let mut manager = ServiceManager::new();
        let id = manager.register(ServiceSpec { max_restarts: 1, ..WORKER }).unwrap();
        assert_eq!(manager.start(id), Ok(ServiceAction::Start));
        assert_eq!(manager.spawn_failed(id, 1), Ok(ServiceAction::Restart));
        let record = manager.record(id).unwrap();
        assert_eq!(record.state, ServiceState::RestartPending);
        assert_eq!(record.pid, None);
        assert_eq!(record.last_exit, Some(-1));
        assert_eq!(record.restart_count, 1);
        manager.start(id).unwrap();
        assert_eq!(manager.spawn_failed(id, 11), Ok(ServiceAction::Failed));
        assert_eq!(manager.record(id).unwrap().last_exit, Some(-11));
        assert_eq!(manager.record(id).unwrap().state, ServiceState::Failed);
        // A failed service cannot fail again: the slot is terminal.
        assert_eq!(manager.spawn_failed(id, 1), Err(LifecycleError::NotStarting));
    }

    #[test]
    fn spawn_failure_is_rejected_outside_starting() {
        let mut manager = ServiceManager::new();
        let id = manager.register(WORKER).unwrap();
        assert_eq!(manager.spawn_failed(id, 1), Err(LifecycleError::NotStarting));
        manager.start(id).unwrap();
        manager.spawned(id, 5).unwrap();
        assert_eq!(manager.spawn_failed(id, 1), Err(LifecycleError::NotStarting));
        assert_eq!(manager.record(id).unwrap().state, ServiceState::Running);
    }

    #[test]
    fn stopping_a_running_service_ignores_the_policy() {
        let mut manager = ServiceManager::new();
        let id = manager
            .register(ServiceSpec { restart: RestartPolicy::Always, max_restarts: 3, ..WORKER })
            .unwrap();
        manager.start(id).unwrap();
        manager.spawned(id, 4).unwrap();
        assert_eq!(manager.stopped(id, 4, -14), Ok(()));
        let record = manager.record(id).unwrap();
        assert_eq!(record.state, ServiceState::Stopped);
        assert_eq!(record.restart_count, 0);
        assert!(manager.is_settled());
        assert_eq!(manager.stopped(id, 4, 0), Err(LifecycleError::PidMismatch));
    }

    #[test]
    fn cancelling_removes_a_pending_restart_without_touching_other_states() {
        let mut manager = ServiceManager::new();
        let id = manager.register(WORKER).unwrap();
        manager.start(id).unwrap();
        manager.spawned(id, 4).unwrap();
        assert_eq!(manager.exited(id, 4, 1), Ok(ServiceAction::Restart));
        assert!(manager.is_pending());
        assert_eq!(manager.cancel(id), Ok(()));
        assert_eq!(manager.record(id).unwrap().state, ServiceState::Stopped);
        assert!(manager.is_settled());
        // A running service is not stopped by cancel.
        manager.start(id).unwrap();
        manager.spawned(id, 5).unwrap();
        assert_eq!(manager.cancel(id), Ok(()));
        assert_eq!(manager.record(id).unwrap().state, ServiceState::Running);
        assert_eq!(manager.cancel(MAX_SERVICES), Err(LifecycleError::UnknownService));
    }

    #[test]
    fn invalid_pids_are_rejected() {
        let mut manager = ServiceManager::new();
        let id = manager.register(WORKER).unwrap();
        manager.start(id).unwrap();
        assert_eq!(manager.spawned(id, 0), Err(LifecycleError::Invalid));
        assert_eq!(manager.record(id).unwrap().state, ServiceState::Starting);
    }

    #[test]
    fn restart_count_cannot_overflow() {
        let mut manager = ServiceManager::new();
        let id = manager
            .register(ServiceSpec {
                restart: RestartPolicy::Always,
                max_restarts: MAX_RESTARTS_LIMIT,
                ..WORKER
            })
            .unwrap();
        let mut pid = 1u64;
        manager.start(id).unwrap();
        manager.spawned(id, pid).unwrap();
        let mut restarts = 0u8;
        loop {
            pid += 1;
            match manager.exited(id, pid - 1, 1).unwrap() {
                ServiceAction::Restart => {
                    restarts += 1;
                    assert!(restarts <= MAX_RESTARTS_LIMIT);
                    manager.start(id).unwrap();
                    manager.spawned(id, pid).unwrap();
                }
                ServiceAction::Failed => break,
                other => panic!("unexpected action {:?}", other),
            }
        }
        assert_eq!(restarts, MAX_RESTARTS_LIMIT);
        assert_eq!(manager.record(id).unwrap().restart_count, MAX_RESTARTS_LIMIT);
    }

    #[test]
    fn error_texts_are_defined() {
        for error in [
            ManifestError::Empty,
            ManifestError::TooLarge,
            ManifestError::LineTooLong,
            ManifestError::FieldCount,
            ManifestError::InvalidName,
            ManifestError::InvalidProgram,
            ManifestError::UnknownPolicy,
            ManifestError::InvalidRestartCount,
            ManifestError::DuplicateService,
            ManifestError::TooManyServices,
            ManifestError::UnknownProgram,
        ] {
            assert!(!error.description().is_empty());
        }
        assert_eq!(ServiceState::RestartPending.name(), "restart-pending");
        assert_eq!(ServiceState::Starting.name(), "starting");
        assert_eq!(ServiceState::Running.name(), "running");
        assert_eq!(ServiceState::Stopped.name(), "stopped");
        assert_eq!(ServiceState::Failed.name(), "failed");
        assert_eq!(RestartPolicy::parse("never"), Some(RestartPolicy::Never));
        assert_eq!(RestartPolicy::parse("on-failure"), Some(RestartPolicy::OnFailure));
        assert_eq!(RestartPolicy::parse("always"), Some(RestartPolicy::Always));
        assert_eq!(RestartPolicy::parse("Always"), None);
        assert_eq!(RestartPolicy::Never.name(), "never");
        assert_eq!(RestartPolicy::Always.name(), "always");
    }
}
