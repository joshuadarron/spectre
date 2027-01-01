//! Game process detection, and tying a helper process's life to SPECTRE's.

use std::process::Child;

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

/// A Windows job object that ends every process in it when it is closed.
///
/// Windows does not end a child with its parent, so a helper that must not
/// outlive SPECTRE is put in one of these. The operating system closes the
/// handle however SPECTRE ends (a normal exit, a crash, being killed), which
/// no code of SPECTRE's own could promise.
#[cfg(windows)]
pub struct KillOnCloseJob {
    handle: windows_sys::Win32::Foundation::HANDLE,
}

// A job handle is a kernel object reference, usable from any thread.
#[cfg(windows)]
unsafe impl Send for KillOnCloseJob {}
#[cfg(windows)]
unsafe impl Sync for KillOnCloseJob {}

#[cfg(windows)]
impl KillOnCloseJob {
    pub fn new() -> std::io::Result<Self> {
        use windows_sys::Win32::System::JobObjects::{
            CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };
        // No security attributes, so the handle is not inherited: a child
        // holding it would keep the job open after SPECTRE is gone.
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let job = Self { handle };
        // Plain numbers and counters, for which all zeroes means "no limit".
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let set = unsafe {
            SetInformationJobObject(
                job.handle,
                JobObjectExtendedLimitInformation,
                std::ptr::from_ref(&limits).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if set == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(job)
    }

    /// Puts `child`, and everything it starts from now on, in the job.
    pub fn assign(&self, child: &Child) -> std::io::Result<()> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
        let assigned = unsafe { AssignProcessToJobObject(self.handle, child.as_raw_handle()) };
        if assigned == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }
}

#[cfg(windows)]
impl Drop for KillOnCloseJob {
    fn drop(&mut self) {
        unsafe { windows_sys::Win32::Foundation::CloseHandle(self.handle) };
    }
}

/// Makes `child` end when this process does, however that happens.
///
/// All such children share one job that is never closed by SPECTRE, only
/// by the operating system when the process is gone. Elsewhere than on
/// Windows this does nothing and the caller's own clean-up is all there is.
pub fn end_with_this_process(child: &Child) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::sync::Mutex;
        static JOB: Mutex<Option<KillOnCloseJob>> = Mutex::new(None);
        let mut job = JOB.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if job.is_none() {
            *job = Some(KillOnCloseJob::new()?);
        }
        job.as_ref().expect("just created").assign(child)
    }
    #[cfg(not(windows))]
    {
        let _ = child;
        Ok(())
    }
}

#[cfg(all(test, windows))]
mod tests {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use super::*;

    /// A harmless program that would run for a minute if left alone.
    fn long_lived() -> Child {
        Command::new("ping")
            .args(["-n", "60", "127.0.0.1"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    }

    #[test]
    fn closing_the_job_ends_the_processes_in_it() {
        let mut child = long_lived();
        let job = KillOnCloseJob::new().unwrap();
        job.assign(&child).unwrap();
        assert!(child.try_wait().unwrap().is_none(), "still running");
        // What the operating system does when SPECTRE ends in any way.
        drop(job);
        let started = Instant::now();
        while child.try_wait().unwrap().is_none() {
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "the child outlived its job"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn a_child_tied_to_this_process_keeps_running_while_it_does() {
        let mut child = long_lived();
        end_with_this_process(&child).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        assert!(child.try_wait().unwrap().is_none());
        let _ = child.kill();
        let _ = child.wait();
    }
}
