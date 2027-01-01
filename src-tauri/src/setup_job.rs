//! A long job that runs at most once at a time and that any number of
//! callers can wait for.
//!
//! Setup is one of these. The settings window used to be the only thing
//! that knew setup was running, and it forgot when the player changed tab,
//! so a second run could start and write the same downloads as the first.
//! Here the run belongs to the process: asking for it while it is running
//! joins it, and its progress can be read by a window that opened late.

use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard};

use tokio::sync::watch;

/// The job, or the lack of one. `T` is what a run ends with.
pub struct Job<T> {
    inner: Mutex<Inner<T>>,
}

struct Inner<T> {
    /// Where the running job will put its result. `None` when idle.
    running: Option<watch::Receiver<Option<T>>>,
    /// The last progress line of the running job.
    progress: Option<String>,
}

/// Marks the job idle again when the run ends, however it ends: a run that
/// panicked must not leave every later request waiting on it.
struct Finish<T>(Arc<Job<T>>);

impl<T> Drop for Finish<T> {
    fn drop(&mut self) {
        let mut inner = self.0.lock();
        inner.running = None;
        inner.progress = None;
    }
}

impl<T> Default for Job<T> {
    fn default() -> Self {
        Self {
            inner: Mutex::new(Inner {
                running: None,
                progress: None,
            }),
        }
    }
}

impl<T> Job<T> {
    fn lock(&self) -> MutexGuard<'_, Inner<T>> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn is_running(&self) -> bool {
        self.lock().running.is_some()
    }

    /// The running job's last progress line, if it is running and has said
    /// anything yet.
    pub fn progress(&self) -> Option<String> {
        self.lock().progress.clone()
    }

    /// Records a progress line of the running job. Ignored when idle, so a
    /// late line cannot be shown as the progress of the next run.
    pub fn note_progress(&self, line: &str) {
        let mut inner = self.lock();
        if inner.running.is_some() {
            inner.progress = Some(line.to_string());
        }
    }
}

impl<T: Clone + Send + Sync + 'static> Job<T> {
    /// Waits for the job and returns what it ended with. `start` is called
    /// only when no run is in progress; otherwise the caller joins the run
    /// there is. The run is its own task, so it goes on when the caller
    /// (a window that was closed, say) stops waiting.
    ///
    /// Returns `None` only when the run ended without a result, which
    /// means it panicked.
    pub async fn run<F, Fut>(self: &Arc<Self>, start: F) -> Option<T>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = T> + Send + 'static,
    {
        let mut result = {
            let mut inner = self.lock();
            match &inner.running {
                Some(result) => result.clone(),
                None => {
                    let (done, result) = watch::channel(None);
                    inner.running = Some(result.clone());
                    inner.progress = None;
                    let work = start();
                    let finish = Finish(self.clone());
                    tauri::async_runtime::spawn(async move {
                        let outcome = work.await;
                        // Idle before the result is out: whoever is told the
                        // run ended can start the next one at once.
                        drop(finish);
                        let _ = done.send(Some(outcome));
                    });
                    result
                }
            }
        };
        let outcome = result.wait_for(Option::is_some).await.ok()?;
        outcome.clone()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use tokio::sync::Notify;

    use super::*;

    /// A run that counts itself and then waits to be let go.
    fn held(
        runs: &Arc<AtomicUsize>,
        release: &Arc<Notify>,
    ) -> impl Future<Output = usize> + Send + 'static {
        let runs = runs.clone();
        let release = release.clone();
        async move {
            let number = runs.fetch_add(1, Ordering::SeqCst) + 1;
            release.notified().await;
            number
        }
    }

    async fn until(mut done: impl FnMut() -> bool) {
        for _ in 0..2000 {
            if done() {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        panic!("timed out");
    }

    #[test]
    fn run_setup_twice_concurrently_joins_the_same_run() {
        tauri::async_runtime::block_on(async {
            let job = Arc::new(Job::<usize>::default());
            let runs = Arc::new(AtomicUsize::new(0));
            let release = Arc::new(Notify::new());

            let first = {
                let (job, runs, release) = (job.clone(), runs.clone(), release.clone());
                tauri::async_runtime::spawn(async move { job.run(|| held(&runs, &release)).await })
            };
            until(|| runs.load(Ordering::SeqCst) == 1).await;
            assert!(job.is_running());
            job.note_progress("Downloading: 40%");

            // What a settings panel does when it is opened again mid-run.
            let second = {
                let (job, runs, release) = (job.clone(), runs.clone(), release.clone());
                tauri::async_runtime::spawn(async move { job.run(|| held(&runs, &release)).await })
            };
            // Give the second request every chance to start a run of its own.
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            assert_eq!(runs.load(Ordering::SeqCst), 1, "a second run was started");
            assert_eq!(job.progress().as_deref(), Some("Downloading: 40%"));

            release.notify_one();
            assert_eq!(first.await.unwrap(), Some(1));
            assert_eq!(second.await.unwrap(), Some(1));
            assert!(!job.is_running());
            assert_eq!(job.progress(), None);
        });
    }

    #[test]
    fn a_finished_job_can_be_run_again() {
        tauri::async_runtime::block_on(async {
            let job = Arc::new(Job::<usize>::default());
            let runs = Arc::new(AtomicUsize::new(0));
            let release = Arc::new(Notify::new());
            // A permit kept for each run, so neither waits.
            release.notify_one();
            assert_eq!(job.run(|| held(&runs, &release)).await, Some(1));
            release.notify_one();
            assert_eq!(job.run(|| held(&runs, &release)).await, Some(2));
        });
    }

    #[test]
    fn the_run_goes_on_when_the_caller_stops_waiting() {
        tauri::async_runtime::block_on(async {
            let job = Arc::new(Job::<usize>::default());
            let runs = Arc::new(AtomicUsize::new(0));
            let release = Arc::new(Notify::new());

            let caller = {
                let (job, runs, release) = (job.clone(), runs.clone(), release.clone());
                tauri::async_runtime::spawn(async move { job.run(|| held(&runs, &release)).await })
            };
            until(|| runs.load(Ordering::SeqCst) == 1).await;
            // The window that asked for setup is closed.
            caller.abort();
            let _ = caller.await;
            assert!(job.is_running());

            // Whoever asks next gets the result of the run that was going.
            let next = {
                let (job, runs, release) = (job.clone(), runs.clone(), release.clone());
                tauri::async_runtime::spawn(async move { job.run(|| held(&runs, &release)).await })
            };
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            release.notify_one();
            assert_eq!(next.await.unwrap(), Some(1));
            assert_eq!(runs.load(Ordering::SeqCst), 1);
        });
    }

    #[test]
    fn a_run_that_panics_leaves_the_job_idle() {
        tauri::async_runtime::block_on(async {
            let job = Arc::new(Job::<usize>::default());
            let outcome = job
                .run(|| async {
                    if true {
                        panic!("setup fell over");
                    }
                    0
                })
                .await;
            assert_eq!(outcome, None);
            until(|| !job.is_running()).await;
            assert_eq!(job.run(|| async { 7 }).await, Some(7));
        });
    }

    #[test]
    fn progress_is_only_kept_while_running() {
        let job = Job::<usize>::default();
        job.note_progress("left over from a run that has ended");
        assert_eq!(job.progress(), None);
    }
}
