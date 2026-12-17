//! Service lifecycle policy for the Phase 9 init supervisor.
//!
//! This module deliberately does not spawn programs or touch the filesystem.
//! It owns the policy state that init uses: service identity, desired state,
//! restart policy, bounded restart attempts, and terminal failure. Keeping the
//! policy separate makes crash/restart behavior testable without booting QEMU.

#![allow(dead_code)]

pub const MAX_SERVICES: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestartPolicy {
    Never,
    OnFailure,
    Always,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceState {
    Empty,
    Stopped,
    Starting,
    Running,
    RestartPending,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceAction {
    None,
    Start,
    Restart,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServiceSpec {
    pub name: &'static str,
    pub program: &'static str,
    pub restart: RestartPolicy,
    pub max_restarts: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServiceRecord {
    pub spec: ServiceSpec,
    pub state: ServiceState,
    pub pid: Option<u64>,
    pub restart_count: u8,
    pub last_exit: Option<i32>,
}

impl ServiceRecord {
    fn new(spec: ServiceSpec) -> Self {
        Self {
            spec,
            state: ServiceState::Stopped,
            pid: None,
            restart_count: 0,
            last_exit: None,
        }
    }
}

pub struct ServiceManager {
    records: [Option<ServiceRecord>; MAX_SERVICES],
}

impl ServiceManager {
    pub const fn new() -> Self {
        Self {
            records: [const { None }; MAX_SERVICES],
        }
    }

    pub fn register(&mut self, spec: ServiceSpec) -> Result<usize, RegisterError> {
        if self.find(spec.name).is_some() {
            return Err(RegisterError::Duplicate);
        }
        let Some(slot) = self.records.iter().position(Option::is_none) else {
            return Err(RegisterError::Capacity);
        };
        self.records[slot] = Some(ServiceRecord::new(spec));
        Ok(slot)
    }

    pub fn find(&self, name: &str) -> Option<usize> {
        self.records.iter().position(|record| {
            record.is_some_and(|record| record.spec.name == name)
        })
    }

    pub fn record(&self, id: usize) -> Option<ServiceRecord> {
        self.records.get(id).and_then(|record| *record)
    }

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
            ServiceState::Starting | ServiceState::Running => {
                Err(LifecycleError::AlreadyRunning)
            }
            ServiceState::Empty => Err(LifecycleError::Invalid),
        }
    }

    pub fn spawned(&mut self, id: usize, pid: u64) -> Result<(), LifecycleError> {
        if pid == 0 {
            return Err(LifecycleError::Invalid);
        }
        let record = self.get_mut(id)?;
        if record.state != ServiceState::Starting || record.pid.is_some() {
            return Err(LifecycleError::NotStarting);
        }
        record.pid = Some(pid);
        record.state = ServiceState::Running;
        Ok(())
    }

    pub fn exited(&mut self, id: usize, pid: u64, status: i32) -> Result<ServiceAction, LifecycleError> {
        let record = self.get_mut(id)?;
        if record.state != ServiceState::Running || record.pid != Some(pid) {
            return Err(LifecycleError::PidMismatch);
        }
        record.pid = None;
        record.last_exit = Some(status);
        let success = status == 0;
        match (record.spec.restart, success) {
            (RestartPolicy::Never, _) | (RestartPolicy::OnFailure, true) => {
                record.state = ServiceState::Stopped;
                Ok(ServiceAction::None)
            }
            (RestartPolicy::OnFailure, false) | (RestartPolicy::Always, _) => {
                if record.restart_count >= record.spec.max_restarts {
                    record.state = ServiceState::Failed;
                    Ok(ServiceAction::Failed)
                } else {
                    record.restart_count = record.restart_count.saturating_add(1);
                    record.state = ServiceState::RestartPending;
                    Ok(ServiceAction::Restart)
                }
            }
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = (usize, ServiceRecord)> + '_ {
        self.records.iter().enumerate().filter_map(|(id, record)| {
            record.map(|record| (id, record))
        })
    }

    fn get_mut(&mut self, id: usize) -> Result<&mut ServiceRecord, LifecycleError> {
        self.records
            .get_mut(id)
            .and_then(Option::as_mut)
            .ok_or(LifecycleError::UnknownService)
    }
}

impl Default for ServiceManager {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegisterError {
    Duplicate,
    Capacity,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LifecycleError {
    UnknownService,
    Invalid,
    Failed,
    AlreadyRunning,
    NotStarting,
    PidMismatch,
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORKER: ServiceSpec = ServiceSpec {
        name: "worker",
        program: "/bin/worker",
        restart: RestartPolicy::OnFailure,
        max_restarts: 2,
    };

    #[test]
    fn registration_rejects_duplicates_and_capacity() {
        let mut manager = ServiceManager::new();
        assert_eq!(manager.register(WORKER), Ok(0));
        assert_eq!(manager.register(WORKER), Err(RegisterError::Duplicate));
        let names = ["one", "two", "three", "four", "five", "six", "seven"];
        for (index, name) in names.into_iter().enumerate() {
            assert_eq!(manager.register(ServiceSpec { name, ..WORKER }), Ok(index + 1));
        }
        assert_eq!(manager.register(ServiceSpec { name: "overflow", ..WORKER }), Err(RegisterError::Capacity));
    }

    #[test]
    fn lifecycle_requires_start_then_spawn() {
        let mut manager = ServiceManager::new();
        let id = manager.register(WORKER).unwrap();
        assert_eq!(manager.spawned(id, 7), Err(LifecycleError::NotStarting));
        assert_eq!(manager.start(id), Ok(ServiceAction::Start));
        assert_eq!(manager.start(id), Err(LifecycleError::AlreadyRunning));
        assert_eq!(manager.spawned(id, 7), Ok(()));
        assert_eq!(manager.record(id).unwrap().state, ServiceState::Running);
    }

    #[test]
    fn pid_mismatch_cannot_change_service_state() {
        let mut manager = ServiceManager::new();
        let id = manager.register(WORKER).unwrap();
        manager.start(id).unwrap();
        manager.spawned(id, 7).unwrap();
        assert_eq!(manager.exited(id, 8, 1), Err(LifecycleError::PidMismatch));
        assert_eq!(manager.record(id).unwrap().state, ServiceState::Running);
    }

    #[test]
    fn on_failure_restarts_with_a_bounded_attempt_count() {
        let mut manager = ServiceManager::new();
        let id = manager.register(WORKER).unwrap();
        manager.start(id).unwrap();
        manager.spawned(id, 7).unwrap();
        assert_eq!(manager.exited(id, 7, 1), Ok(ServiceAction::Restart));
        assert_eq!(manager.record(id).unwrap().restart_count, 1);
        manager.start(id).unwrap();
        manager.spawned(id, 8).unwrap();
        assert_eq!(manager.exited(id, 8, 1), Ok(ServiceAction::Restart));
        manager.start(id).unwrap();
        manager.spawned(id, 9).unwrap();
        assert_eq!(manager.exited(id, 9, 1), Ok(ServiceAction::Failed));
        assert_eq!(manager.record(id).unwrap().state, ServiceState::Failed);
        assert_eq!(manager.start(id), Err(LifecycleError::Failed));
    }

    #[test]
    fn successful_on_failure_service_stops_without_restart() {
        let mut manager = ServiceManager::new();
        let id = manager.register(WORKER).unwrap();
        manager.start(id).unwrap();
        manager.spawned(id, 4).unwrap();
        assert_eq!(manager.exited(id, 4, 0), Ok(ServiceAction::None));
        assert_eq!(manager.record(id).unwrap().state, ServiceState::Stopped);
    }

    #[test]
    fn always_policy_restarts_after_success() {
        let mut manager = ServiceManager::new();
        let id = manager.register(ServiceSpec {
            restart: RestartPolicy::Always,
            max_restarts: 1,
            ..WORKER
        }).unwrap();
        manager.start(id).unwrap();
        manager.spawned(id, 4).unwrap();
        assert_eq!(manager.exited(id, 4, 0), Ok(ServiceAction::Restart));
    }
}
