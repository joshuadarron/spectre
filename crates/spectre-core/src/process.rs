//! Game process detection.

use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};

/// One run of a program. The process id together with the start time tells
/// two runs apart even when the system reuses the id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunningProcess {
    pub pid: u32,
    /// Seconds since the Unix epoch.
    pub started: u64,
}

/// Watches the process table for a set of executable names.
///
/// Refreshing only the process list (no CPU, memory or disk statistics) keeps
/// each check cheap enough to run every couple of seconds beside a game.
pub struct ProcessWatcher {
    system: System,
}

impl Default for ProcessWatcher {
    fn default() -> Self {
        Self::new()
    }
}

impl ProcessWatcher {
    pub fn new() -> Self {
        Self {
            system: System::new(),
        }
    }

    /// The running process whose executable name is one of `names`, if any.
    /// With several, the one that started first.
    pub fn find(&mut self, names: &[String]) -> Option<RunningProcess> {
        self.system.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing(),
        );
        self.system
            .processes()
            .values()
            .filter(|process| {
                let running = process.name().to_string_lossy();
                names.iter().any(|name| running.eq_ignore_ascii_case(name))
            })
            .map(|process| RunningProcess {
                pid: process.pid().as_u32(),
                started: process.start_time(),
            })
            .min_by_key(|process| (process.started, process.pid))
    }

    /// True when any process has one of `names` as its executable name.
    pub fn any_running(&mut self, names: &[String]) -> bool {
        self.find(names).is_some()
    }

    /// Ends every process with the given executable name. Returns how many.
    pub fn kill_by_name(&mut self, name: &str) -> usize {
        self.system.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing(),
        );
        self.system
            .processes()
            .values()
            .filter(|process| process.name().to_string_lossy().eq_ignore_ascii_case(name))
            .filter(|process| process.kill())
            .count()
    }
}
