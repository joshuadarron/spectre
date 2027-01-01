//! Usage events and question traces shared with the developer.
//!
//! SPECTRE is an experiment in coaching, and it can only be improved by
//! seeing how it is used and how its answers turn out. With the player's
//! agreement, and only then, two things leave the computer: usage events,
//! which go to PostHog, and each question's trace, which goes to an
//! evaluation system hosted on RocketRide. Audio is never among them.
//!
//! The rest of the app calls [`event`] and [`trace`] and nothing else.
//! Both do nothing unless the player has said yes and this build was given
//! the keys (see [`config`]). What they accept is written to a durable
//! [`outbox`] first and sent from there in the background, so a slow or
//! dead connection never touches the answer path.
//!
//! This module is a boundary: a failure in here is logged and dropped,
//! never returned, because nothing about reporting may cost the player an
//! answer or show them an error.

pub mod config;
pub mod eval;
pub mod install;
pub mod machine;
pub mod outbox;
pub mod posthog;
pub mod sender;
pub mod transport;

use std::sync::{OnceLock, RwLock};
use std::time::{Duration, Instant};

use anyhow::Result;
use serde_json::{json, Map, Value};
use tokio::sync::Notify;
use uuid::Uuid;

use crate::answer;
use crate::paths;
use crate::settings::{Settings, Theme};
use crate::trace::Trace;
use config::Config;
use machine::Machine;
use outbox::{Depth, Limits, Outbox, Sink};
use transport::{Http, Transport};

/// Where the privacy policy is published.
pub const PRIVACY_URL: &str = "https://joshuadarron.github.io/spectre/privacy.html";

/// How the sender spaces its passes to one sink.
#[derive(Debug, Clone, Copy)]
struct Pace {
    /// How long new items are left to gather before a pass, so a question's
    /// handful of events goes out as one batch.
    gather: Duration,
    /// A pass is made this often even when nothing new was queued, to retry
    /// what an earlier pass could not deliver.
    idle_interval: Duration,
    /// The wait after the sink could not be reached, doubled each time up
    /// to the longest wait.
    first_backoff: Duration,
    longest_backoff: Duration,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            gather: Duration::from_secs(3),
            idle_interval: Duration::from_secs(60),
            first_backoff: Duration::from_secs(30),
            longest_backoff: Duration::from_secs(30 * 60),
        }
    }
}

/// What telemetry needs to know from settings: whether it may send, and
/// the handful of settings that go out as properties. No setting that
/// could be personal (a device name, an address) is among them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Context {
    /// The player's answer to the sharing question: `None` until asked.
    pub share_usage: Option<bool>,
    pub game: String,
    pub theme: &'static str,
    pub chat_model: String,
    pub embed_model: String,
    pub speech_model: String,
}

impl Context {
    /// Reads the context out of settings.
    pub fn from_settings(settings: &Settings) -> Self {
        Self {
            share_usage: settings.share_usage,
            game: settings.game.clone(),
            theme: match settings.theme {
                Theme::Dark => "dark",
                Theme::Light => "light",
            },
            chat_model: settings.chat_model.clone(),
            embed_model: settings.embedding_model.clone(),
            speech_model: settings.whisper_model.clone(),
        }
    }
}

/// What `spectre-kb telemetry status` reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub share_usage: Option<bool>,
    pub install_id: String,
    pub has_posthog: bool,
    pub has_eval: bool,
    pub queued: Depth,
}

/// The telemetry of one install. The app has one, held in a global; tests
/// make their own.
pub struct Telemetry {
    config: Config,
    install_id: String,
    /// Names this run of the app, so events can be grouped by session.
    session_id: String,
    outbox: Outbox,
    context: RwLock<Context>,
    machine: RwLock<Machine>,
    /// Wakes a sink's sender when something is queued for it. One per
    /// sink, as is everything else about sending: see [`Telemetry::run`].
    wake: [Notify; Sink::ALL.len()],
    /// Held for the length of a pass to one sink, so the background sender
    /// and the flush on exit never send the same items twice.
    draining: [tokio::sync::Mutex<()>; Sink::ALL.len()],
    started: Instant,
}

impl Telemetry {
    /// Puts the parts together and makes the outbox agree with the
    /// player's answer: unless it is yes, whatever an earlier run left
    /// queued is thrown away before anything else can happen to it. That
    /// covers a run that died, or failed, between saving a "no" and
    /// emptying the queue.
    pub fn start(
        config: Config,
        install_id: String,
        outbox: Outbox,
        context: Context,
        machine: Machine,
    ) -> Result<Self> {
        let telemetry = Self::new(config, install_id, outbox, context, machine);
        if !telemetry.is_sharing() {
            telemetry.outbox.clear()?;
        }
        Ok(telemetry)
    }

    /// Puts the parts together. Nothing is read from disk or sent.
    pub fn new(
        config: Config,
        install_id: String,
        outbox: Outbox,
        context: Context,
        machine: Machine,
    ) -> Self {
        Self {
            config,
            install_id,
            session_id: Uuid::new_v4().to_string(),
            outbox,
            context: RwLock::new(context),
            machine: RwLock::new(machine),
            wake: Default::default(),
            draining: Default::default(),
            started: Instant::now(),
        }
    }

    fn context(&self) -> Context {
        self.context
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn machine(&self) -> Machine {
        self.machine
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Whether the player has agreed to sharing. Everything else in here
    /// asks this first.
    pub fn is_sharing(&self) -> bool {
        self.context().share_usage == Some(true)
    }

    /// The outbox, for looking at what is queued.
    pub fn outbox(&self) -> &Outbox {
        &self.outbox
    }

    /// Seconds since this run of the app started.
    pub fn session_secs(&self) -> u64 {
        self.started.elapsed().as_secs()
    }

    /// Takes on new settings and makes the outbox agree with them. The
    /// rule is on the state, not on the change: whenever the answer is not
    /// yes the queue is emptied, whether or not this process ever saw a
    /// yes, and a failure to empty it is the caller's to report. A "no"
    /// takes effect even then: nothing more is queued or sent. The queue
    /// is emptied on the way into a yes as well, so nothing an earlier
    /// clear failed to remove can be sent under the new agreement; if that
    /// fails the yes is not taken on, and nothing is sent.
    pub fn configure(&self, settings: &Settings) -> Result<()> {
        // Held across the clear: `queue` adds under the same lock, so no
        // item can slip in between the answer changing and the clear.
        let mut context = self
            .context
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let was_sharing = context.share_usage == Some(true);
        let new = Context::from_settings(settings);
        if new.share_usage == Some(true) {
            // Emptied before sharing is switched on, never after: a queue
            // that cannot be emptied must not meet a sender that may send.
            if !was_sharing {
                self.outbox.clear()?;
            }
            *context = new;
            return Ok(());
        }
        // Switched off before the clear, so that a clear that fails still
        // leaves nothing being queued or sent.
        *context = new;
        self.outbox.clear()?;
        Ok(())
    }

    /// Adds an item to the outbox if the player is sharing, and wakes the
    /// sink's sender. The answer is read and the item added under one lock,
    /// so an item is never added after a "no" has emptied the queue.
    fn queue(&self, sink: Sink, body: &str) -> Result<()> {
        let context = self
            .context
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if context.share_usage != Some(true) {
            return Ok(());
        }
        self.outbox.push(sink, body)?;
        drop(context);
        self.wake[sink.index()].notify_one();
        Ok(())
    }

    /// Records the primary display's size and the overlay window's, in
    /// physical pixels, once the app knows them.
    pub fn set_display(&self, screen: Option<[u32; 2]>, window: Option<[u32; 2]>) {
        let mut machine = self
            .machine
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(screen) = screen {
            machine.screen = screen;
        }
        if let Some(window) = window {
            machine.window = window;
        }
    }

    /// The properties every event carries.
    fn common_properties(&self) -> Map<String, Value> {
        let context = self.context();
        let machine = self.machine();
        let common = json!({
            "$lib": "spectre",
            "session_id": self.session_id,
            "app_version": env!("CARGO_PKG_VERSION"),
            "os": machine.os,
            "os_version": machine.os_version,
            "cpu": machine.cpu,
            "cpu_cores": machine.cores,
            "memory_mb": machine.memory_mb,
            "gpu": machine.gpu,
            "screen_width": machine.screen[0],
            "screen_height": machine.screen[1],
            "window_width": machine.window[0],
            "window_height": machine.window[1],
            "game": context.game,
            "theme": context.theme,
            "chat_model": context.chat_model,
            "embed_model": context.embed_model,
            "speech_model": context.speech_model,
        });
        match common {
            Value::Object(properties) => properties,
            _ => Map::new(),
        }
    }

    /// Queues a usage event, if the player is sharing and this build has
    /// somewhere to send it. `properties` is a JSON object of the event's
    /// own properties; anything else is ignored.
    pub fn event(&self, name: &str, properties: Value) -> Result<()> {
        if !self.is_sharing() || self.config.posthog.is_none() {
            return Ok(());
        }
        let mut all = self.common_properties();
        if let Value::Object(own) = properties {
            all.extend(own);
        }
        let body = posthog::capture(name, &self.install_id, all, &sender::now());
        self.queue(Sink::PostHog, &body.to_string())
    }

    /// Queues one question's trace for the evaluation system and the
    /// events it stands for in PostHog, under one new trace id so the two
    /// can be joined. `kb_version` is only called when the trace is going
    /// to be sent, since working it out reads the knowledge base.
    pub fn trace(&self, trace: &Trace, kb_version: impl FnOnce() -> Option<String>) -> Result<()> {
        if !self.is_sharing() || !self.config.has_sink() {
            return Ok(());
        }
        let trace_id = Uuid::new_v4().to_string();
        if self.config.eval.is_some() {
            let context = self.context();
            let kb_version = kb_version();
            let envelope = eval::Envelope {
                schema: eval::SCHEMA,
                trace_id: &trace_id,
                install_id: &self.install_id,
                sent_at: &sender::now(),
                app_version: env!("CARGO_PKG_VERSION"),
                game: &trace.game,
                chat_model: &context.chat_model,
                embed_model: &context.embed_model,
                speech_model: &context.speech_model,
                prompt_version: &answer::prompt_version(),
                kb_version: kb_version.as_deref(),
                machine: &self.machine(),
                trace,
            };
            self.queue(Sink::Eval, &serde_json::to_string(&envelope)?)?;
        }
        for (name, properties) in posthog::question_events(trace, &trace_id) {
            self.event(name, properties)?;
        }
        Ok(())
    }

    /// Makes one pass over the outbox with `transport`, to both sinks at
    /// once so neither waits for the other. Does nothing while the player
    /// is not sharing.
    pub async fn drain(&self, transport: &impl Transport) -> Result<sender::Pass> {
        let (events, traces) = tokio::join!(
            self.drain_sink(transport, Sink::PostHog),
            self.drain_sink(transport, Sink::Eval),
        );
        Ok(events?.and(traces?))
    }

    /// Makes one pass over what is queued for `sink`.
    pub async fn drain_sink(&self, transport: &impl Transport, sink: Sink) -> Result<sender::Pass> {
        let _one_at_a_time = self.draining[sink.index()].lock().await;
        if !self.is_sharing() {
            return Ok(sender::Pass::default());
        }
        sender::drain(&self.outbox, &self.config, transport, sink, || {
            self.is_sharing()
        })
        .await
    }

    fn has(&self, sink: Sink) -> bool {
        match sink {
            Sink::PostHog => self.config.posthog.is_some(),
            Sink::Eval => self.config.eval.is_some(),
        }
    }

    /// Sends what is queued for as long as the app runs. Each sink has its
    /// own sender with its own waits, so a sink that cannot be reached
    /// never holds up delivery to the other.
    pub async fn run(&self, transport: &impl Transport) {
        self.run_at(transport, Pace::default()).await;
    }

    async fn run_at(&self, transport: &impl Transport, pace: Pace) {
        tokio::join!(
            self.run_sink(transport, Sink::PostHog, pace),
            self.run_sink(transport, Sink::Eval, pace),
        );
    }

    /// One sink's sender: a pass shortly after anything is queued for it,
    /// and a retry now and then otherwise, with longer and longer waits
    /// while it cannot be reached.
    async fn run_sink(&self, transport: &impl Transport, sink: Sink, pace: Pace) {
        if !self.has(sink) {
            return;
        }
        let mut backoff = pace.first_backoff;
        loop {
            let pass = self.drain_sink(transport, sink).await;
            let is_unreachable = match pass {
                Ok(pass) => pass.is_unreachable,
                Err(err) => {
                    report("sending", &err);
                    true
                }
            };
            if is_unreachable {
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(pace.longest_backoff);
                continue;
            }
            backoff = pace.first_backoff;
            let woken = self.wake[sink.index()].notified();
            let _ = tokio::time::timeout(pace.idle_interval, woken).await;
            tokio::time::sleep(pace.gather).await;
        }
    }

    /// What `spectre-kb telemetry status` prints.
    pub fn status(&self) -> Result<Status> {
        Ok(Status {
            share_usage: self.context().share_usage,
            install_id: self.install_id.clone(),
            has_posthog: self.config.posthog.is_some(),
            has_eval: self.config.eval.is_some(),
            queued: self.outbox.depth()?,
        })
    }
}

static GLOBAL: OnceLock<Telemetry> = OnceLock::new();

/// A telemetry failure is logged here and goes no further. That is by
/// design: see the module comment. A release build has no console, so there
/// the line goes nowhere; a development build shows it.
fn report(doing: &str, err: &anyhow::Error) {
    eprintln!("telemetry: {doing} failed: {err:#}");
}

/// Opens this install's telemetry from the files in the data folder. Unless
/// the player's answer is yes, anything left queued there is discarded.
pub fn open(settings: &Settings) -> Result<Telemetry> {
    Telemetry::start(
        Config::from_build(),
        install::install_id()?,
        Outbox::open(&paths::telemetry_outbox_file()?, Limits::default())?,
        Context::from_settings(settings),
        Machine::detect(),
    )
}

/// Sets up telemetry for this process. Until this is called, and if it
/// fails, [`event`] and [`trace`] do nothing. Calling it again does nothing.
pub fn init(settings: &Settings) {
    if GLOBAL.get().is_some() {
        return;
    }
    match open(settings) {
        Ok(telemetry) => {
            let _ = GLOBAL.set(telemetry);
        }
        Err(err) => report("starting", &err),
    }
}

/// Records a usage event. Does nothing unless the player is sharing and
/// this build has the keys.
pub fn event(name: &str, properties: Value) {
    let Some(telemetry) = GLOBAL.get() else {
        return;
    };
    if let Err(err) = telemetry.event(name, properties) {
        report("queueing an event", &err);
    }
}

/// Hands one question's trace over. Does nothing unless the player is
/// sharing and this build has the keys; `kb_version` is only called when
/// it will be used.
pub fn trace(trace: &Trace, kb_version: impl FnOnce() -> Option<String>) {
    let Some(telemetry) = GLOBAL.get() else {
        return;
    };
    if let Err(err) = telemetry.trace(trace, kb_version) {
        report("queueing a trace", &err);
    }
}

/// Takes on changed settings. For a change to the answer to the sharing
/// question use [`try_configure`], which says when it could not be applied.
pub fn configure(settings: &Settings) {
    if let Err(err) = try_configure(settings) {
        report("applying settings", &err);
    }
}

/// Takes on changed settings, the answer to the sharing question among
/// them. Whenever that answer is not yes, everything unsent is discarded,
/// and an error here means it may not have been: the caller must not tell
/// the player that it was.
pub fn try_configure(settings: &Settings) -> Result<()> {
    if let Some(telemetry) = GLOBAL.get() {
        return telemetry.configure(settings);
    }
    if settings.share_usage == Some(true) {
        return Ok(());
    }
    // Telemetry could not be set up in this process, but the queue an
    // earlier run left on disk is still there to be emptied.
    let path = paths::telemetry_outbox_file()?;
    if path.is_file() {
        Outbox::open(&path, Limits::default())?.clear()?;
    }
    Ok(())
}

/// Records the primary display's and the overlay window's size, in
/// physical pixels.
pub fn set_display(screen: Option<[u32; 2]>, window: Option<[u32; 2]>) {
    if let Some(telemetry) = GLOBAL.get() {
        telemetry.set_display(screen, window);
    }
}

/// Seconds since telemetry was set up, which is when the app started.
pub fn session_secs() -> u64 {
    GLOBAL.get().map(Telemetry::session_secs).unwrap_or(0)
}

/// The state of this process's telemetry, for the settings window. `None`
/// when it could not be set up.
pub fn current_status() -> Option<Status> {
    GLOBAL.get().and_then(|telemetry| telemetry.status().ok())
}

/// Sends what is queued for as long as the app runs. Spawn it once, after
/// [`init`]; it returns at once when there is nothing to send to.
pub async fn run() {
    let Some(telemetry) = GLOBAL.get() else {
        return;
    };
    match Http::new() {
        Ok(http) => telemetry.run(&http).await,
        Err(err) => report("starting the sender", &err),
    }
}

/// One last attempt to send what is queued, given up after `timeout`. For
/// shutdown: what does not get out stays queued for the next start.
pub async fn flush(timeout: Duration) {
    let Some(telemetry) = GLOBAL.get() else {
        return;
    };
    let Ok(http) = Http::new() else {
        return;
    };
    if let Ok(Err(err)) = tokio::time::timeout(timeout, telemetry.drain(&http)).await {
        report("the last send", &err);
    }
}

/// Reads the state of telemetry straight from the data folder, without
/// setting it up for this process: for `spectre-kb telemetry status`.
///
/// This is not a pure read. Like every other way of opening the outbox it
/// holds to the rule that the queue is empty unless the player's answer is
/// yes: when `settings` do not say yes, whatever an earlier run left queued
/// is discarded here, and an error is returned if it could not be.
pub fn status(settings: &Settings) -> Result<Status> {
    open(settings)?.status()
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::Mutex;

    use super::config::{EvalConfig, PostHogConfig};
    use super::transport::{Reply, Request};
    use super::*;

    /// Stands in for the network: records what was posted and answers from
    /// a script, then with 200 and an empty body.
    #[derive(Default)]
    struct Scripted {
        posted: Mutex<Vec<Request>>,
        replies: Mutex<VecDeque<Result<Reply, String>>>,
    }

    impl Scripted {
        fn answering(replies: Vec<Result<Reply, String>>) -> Self {
            Self {
                posted: Mutex::default(),
                replies: Mutex::new(replies.into()),
            }
        }

        fn posted(&self) -> Vec<Request> {
            self.posted.lock().unwrap().clone()
        }
    }

    impl Transport for Scripted {
        async fn post(&self, request: Request) -> Result<Reply, String> {
            self.posted.lock().unwrap().push(request);
            self.replies
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(Ok(Reply {
                    status: 200,
                    body: String::new(),
                }))
        }
    }

    /// A network on which the evaluation webhook is dead and PostHog works.
    #[derive(Default)]
    struct EvalDown {
        posted: Mutex<Vec<Request>>,
    }

    impl EvalDown {
        fn posts_to(&self, url: &str) -> usize {
            let posted = self.posted.lock().unwrap();
            posted.iter().filter(|request| request.url == url).count()
        }
    }

    impl Transport for EvalDown {
        async fn post(&self, request: Request) -> Result<Reply, String> {
            let is_eval = request.url == EVAL_URL;
            self.posted.lock().unwrap().push(request);
            if is_eval {
                return Err("connection refused".into());
            }
            Ok(Reply {
                status: 200,
                body: String::new(),
            })
        }
    }

    const POSTHOG_URL: &str = "https://ph.example/batch/";
    const EVAL_URL: &str = "https://rr.example/webhook";

    /// Waits for `is_so`, and fails the test if it takes longer than any
    /// working sender would.
    async fn until(what: &str, is_so: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !is_so() {
            assert!(Instant::now() < deadline, "timed out waiting until {what}");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// An outbox in a file of its own in the temp folder, and the file.
    fn outbox_file() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("spectre-test-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("outbox.sqlite")
    }

    fn answered(share_usage: Option<bool>) -> Settings {
        Settings {
            share_usage,
            ..Settings::default()
        }
    }

    fn both_sinks() -> Config {
        Config {
            posthog: Some(PostHogConfig {
                key: "phc_test".into(),
                host: "https://ph.example".into(),
            }),
            eval: Some(EvalConfig {
                url: "https://rr.example/webhook".into(),
                key: "rr_key".into(),
                content_type: "application/json".into(),
            }),
        }
    }

    fn telemetry(config: Config, share_usage: Option<bool>) -> Telemetry {
        let settings = Settings {
            share_usage,
            ..Settings::default()
        };
        Telemetry::new(
            config,
            "install-1".into(),
            Outbox::in_memory(Limits::default()).unwrap(),
            Context::from_settings(&settings),
            Machine::default(),
        )
    }

    fn question() -> Trace {
        let mut trace = Trace::start("phasmophobia", "how fast is the revenant", None);
        trace.route = "checklist".into();
        trace.answer = Some("Fast.".into());
        trace
    }

    fn ok(body: &str) -> Result<Reply, String> {
        Ok(Reply {
            status: 200,
            body: body.to_string(),
        })
    }

    fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
            .block_on(future)
    }

    #[test]
    fn nothing_is_queued_until_the_player_says_yes() {
        for answer in [None, Some(false)] {
            let telemetry = telemetry(both_sinks(), answer);
            telemetry.event("app_started", json!({})).unwrap();
            telemetry
                .trace(&question(), || {
                    panic!("the knowledge base must not be read")
                })
                .unwrap();
            assert_eq!(telemetry.outbox().depth().unwrap(), Depth::default());
        }
    }

    #[test]
    fn nothing_is_queued_for_a_sink_this_build_has_no_key_for() {
        let telemetry = telemetry(Config::default(), Some(true));
        telemetry.event("app_started", json!({})).unwrap();
        telemetry.trace(&question(), || None).unwrap();
        assert_eq!(telemetry.outbox().depth().unwrap(), Depth::default());

        let only_posthog = Config {
            eval: None,
            ..both_sinks()
        };
        let telemetry = self::telemetry(only_posthog, Some(true));
        telemetry.trace(&question(), || None).unwrap();
        let queued = telemetry.outbox().depth().unwrap();
        assert_eq!(queued.eval, 0);
        assert!(queued.posthog > 0);
    }

    #[test]
    fn a_question_reaches_both_sinks_under_one_trace_id() {
        let telemetry = telemetry(both_sinks(), Some(true));
        telemetry.set_display(Some([2560, 1440]), Some([440, 860]));
        telemetry
            .trace(&question(), || Some("abc123".to_string()))
            .unwrap();

        let traces = telemetry.outbox().oldest(Sink::Eval, 0, 10).unwrap();
        assert_eq!(traces.len(), 1);
        let envelope: Value = serde_json::from_str(&traces[0].body).unwrap();
        assert_eq!(envelope["install_id"], "install-1");
        assert_eq!(envelope["kb_version"], "abc123");
        assert_eq!(envelope["machine"]["window"], json!([440, 860]));
        assert_eq!(envelope["prompt_version"].as_str().unwrap().len(), 12);
        let trace_id = envelope["trace_id"].as_str().unwrap();
        assert_eq!(Uuid::parse_str(trace_id).unwrap().get_version_num(), 4);

        let events = telemetry.outbox().oldest(Sink::PostHog, 0, 10).unwrap();
        let ai_trace = events
            .iter()
            .map(|item| serde_json::from_str::<Value>(&item.body).unwrap())
            .find(|event| event["event"] == "$ai_trace")
            .unwrap();
        assert_eq!(ai_trace["properties"]["$ai_trace_id"], trace_id);
        assert_eq!(ai_trace["distinct_id"], "install-1");
        // Every event says what it ran on.
        assert_eq!(ai_trace["properties"]["screen_width"], 2560);
        assert_eq!(ai_trace["properties"]["game"], "phasmophobia");
        assert_eq!(ai_trace["properties"]["chat_model"], "qwen3.5:4b");
    }

    #[test]
    fn saying_no_later_discards_what_was_not_sent() {
        let telemetry = telemetry(both_sinks(), Some(true));
        telemetry.event("app_started", json!({})).unwrap();
        telemetry.trace(&question(), || None).unwrap();
        let declined = Settings {
            share_usage: Some(false),
            ..Settings::default()
        };
        telemetry.configure(&declined).unwrap();
        assert_eq!(telemetry.outbox().depth().unwrap(), Depth::default());

        let network = Scripted::default();
        let pass = block_on(telemetry.drain(&network)).unwrap();
        assert_eq!(pass.delivered, 0);
        assert!(network.posted().is_empty());
    }

    #[test]
    fn the_queue_is_emptied_whenever_the_answer_is_not_yes() {
        // Not only when a yes turns into a no in this process: here the
        // process never saw a yes, as after a crash between saving the
        // "no" and emptying the queue.
        for answer in [None, Some(false)] {
            let telemetry = telemetry(both_sinks(), answer);
            telemetry.outbox().push(Sink::PostHog, "left over").unwrap();
            telemetry.outbox().push(Sink::Eval, "left over").unwrap();
            telemetry.configure(&answered(answer)).unwrap();
            assert_eq!(telemetry.outbox().depth().unwrap(), Depth::default());
        }
    }

    #[test]
    fn starting_without_a_yes_discards_what_an_earlier_run_left_queued() {
        for answer in [None, Some(false)] {
            let path = outbox_file();
            {
                let earlier = Outbox::open(&path, Limits::default()).unwrap();
                earlier.push(Sink::PostHog, "left over").unwrap();
                earlier.push(Sink::Eval, "left over").unwrap();
            }
            let telemetry = Telemetry::start(
                both_sinks(),
                "install-1".into(),
                Outbox::open(&path, Limits::default()).unwrap(),
                Context::from_settings(&answered(answer)),
                Machine::default(),
            )
            .unwrap();
            assert_eq!(telemetry.outbox().depth().unwrap(), Depth::default());
            drop(telemetry);
            let _ = std::fs::remove_dir_all(path.parent().unwrap());
        }
    }

    #[test]
    fn starting_with_a_yes_keeps_what_an_earlier_run_left_queued() {
        let outbox = Outbox::in_memory(Limits::default()).unwrap();
        outbox.push(Sink::PostHog, "unsent").unwrap();
        let telemetry = Telemetry::start(
            both_sinks(),
            "install-1".into(),
            outbox,
            Context::from_settings(&answered(Some(true))),
            Machine::default(),
        )
        .unwrap();
        assert_eq!(telemetry.outbox().depth().unwrap().posthog, 1);
        // Nor does saving some other setting while sharing discard it.
        telemetry.configure(&answered(Some(true))).unwrap();
        assert_eq!(telemetry.outbox().depth().unwrap().posthog, 1);
    }

    #[test]
    fn saying_yes_never_sends_what_was_queued_before_it() {
        let telemetry = telemetry(both_sinks(), Some(false));
        // Something an earlier clear failed to remove.
        telemetry.outbox().push(Sink::PostHog, "left over").unwrap();
        telemetry.configure(&answered(Some(true))).unwrap();
        assert_eq!(telemetry.outbox().depth().unwrap(), Depth::default());

        let network = Scripted::default();
        block_on(telemetry.drain(&network)).unwrap();
        assert!(network.posted().is_empty());
    }

    #[test]
    fn a_queue_that_cannot_be_emptied_is_reported_to_the_caller() {
        let path = outbox_file();
        let telemetry = Telemetry::new(
            both_sinks(),
            "install-1".into(),
            Outbox::open(&path, Limits::default()).unwrap(),
            Context::from_settings(&answered(Some(true))),
            Machine::default(),
        );
        telemetry.event("app_started", json!({})).unwrap();
        // Breaks the queue under it, so the clear has to fail.
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute_batch("ALTER TABLE outbox RENAME TO broken")
            .unwrap();

        assert!(telemetry.configure(&answered(Some(false))).is_err());
        // The "no" holds all the same: nothing more is queued or sent.
        assert!(!telemetry.is_sharing());
        let network = Scripted::default();
        block_on(telemetry.drain(&network)).unwrap();
        assert!(network.posted().is_empty());
        drop(telemetry);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_yes_is_not_taken_on_when_the_queue_cannot_be_emptied_first() {
        let path = outbox_file();
        let telemetry = Telemetry::new(
            both_sinks(),
            "install-1".into(),
            Outbox::open(&path, Limits::default()).unwrap(),
            Context::from_settings(&answered(Some(false))),
            Machine::default(),
        );
        // Something an earlier clear failed to remove, in a queue that
        // still cannot be cleared: deletes fail, reads work.
        telemetry.outbox().push(Sink::PostHog, "left over").unwrap();
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute_batch(
                "CREATE TRIGGER keep BEFORE DELETE ON outbox
                 BEGIN SELECT RAISE(ABORT, 'no deleting'); END",
            )
            .unwrap();

        assert!(telemetry.configure(&answered(Some(true))).is_err());
        assert!(!telemetry.is_sharing());
        let network = Scripted::default();
        block_on(telemetry.drain(&network)).unwrap();
        assert!(network.posted().is_empty());
        drop(telemetry);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_dead_evaluation_webhook_does_not_slow_delivery_to_posthog() {
        let telemetry = telemetry(both_sinks(), Some(true));
        telemetry.trace(&question(), || None).unwrap();
        let network = EvalDown::default();
        // The webhook's wait is far longer than the test allows, so events
        // only get out in time if they do not share it.
        let pace = Pace {
            gather: Duration::from_millis(5),
            idle_interval: Duration::from_secs(600),
            first_backoff: Duration::from_secs(600),
            longest_backoff: Duration::from_secs(600),
        };
        let posthog_is_empty = || telemetry.outbox().depth().unwrap().posthog == 0;
        block_on(async {
            tokio::select! {
                _ = telemetry.run_at(&network, pace) => unreachable!("the sender never stops"),
                _ = async {
                    until("the first pass is over", || {
                        posthog_is_empty() && network.posts_to(EVAL_URL) == 1
                    })
                    .await;
                    // Queued while the webhook's sender is waiting to retry.
                    telemetry.event("chat_log_opened", json!({})).unwrap();
                    until("the later event is delivered", posthog_is_empty).await;
                } => {}
            }
        });
        assert_eq!(network.posts_to(POSTHOG_URL), 2);
        // The trace was not lost and not retried early.
        assert_eq!(network.posts_to(EVAL_URL), 1);
        assert_eq!(telemetry.outbox().depth().unwrap().eval, 1);
    }

    #[test]
    fn one_sink_being_unreachable_is_not_reported_for_the_other() {
        let telemetry = telemetry(both_sinks(), Some(true));
        telemetry.trace(&question(), || None).unwrap();
        let network = EvalDown::default();
        let events = block_on(telemetry.drain_sink(&network, Sink::PostHog)).unwrap();
        assert!(!events.is_unreachable);
        assert!(events.delivered > 0);
        let traces = block_on(telemetry.drain_sink(&network, Sink::Eval)).unwrap();
        assert!(traces.is_unreachable);
        assert_eq!(traces.delivered, 0);
    }

    #[test]
    fn delivered_items_leave_the_outbox_in_the_order_they_were_queued() {
        let telemetry = telemetry(both_sinks(), Some(true));
        telemetry.event("app_started", json!({})).unwrap();
        telemetry.event("chat_log_opened", json!({})).unwrap();
        telemetry.trace(&question(), || None).unwrap();

        let network = Scripted::default();
        let pass = block_on(telemetry.drain(&network)).unwrap();
        assert!(!pass.is_unreachable);
        assert_eq!(telemetry.outbox().depth().unwrap(), Depth::default());

        let posted = network.posted();
        assert_eq!(posted.len(), 2);
        assert_eq!(posted[0].url, "https://ph.example/batch/");
        let batch: Value = serde_json::from_str(&posted[0].body).unwrap();
        let names: Vec<&str> = batch["batch"]
            .as_array()
            .unwrap()
            .iter()
            .map(|event| event["event"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            [
                "app_started",
                "chat_log_opened",
                "question_asked",
                "answer_shown",
                "$ai_trace"
            ]
        );
        assert_eq!(posted[1].url, "https://rr.example/webhook");
        assert_eq!(posted[1].bearer.as_deref(), Some("rr_key"));
    }

    #[test]
    fn an_unreachable_sink_keeps_everything_queued() {
        let telemetry = telemetry(both_sinks(), Some(true));
        telemetry.event("app_started", json!({})).unwrap();
        telemetry.trace(&question(), || None).unwrap();
        let before = telemetry.outbox().depth().unwrap();

        let offline = Scripted::answering(vec![Err("offline".into()), Err("offline".into())]);
        let pass = block_on(telemetry.drain(&offline)).unwrap();
        assert!(pass.is_unreachable);
        assert_eq!(pass.delivered, 0);
        assert_eq!(telemetry.outbox().depth().unwrap(), before);
        // Being offline is not held against the items.
        let trace = &telemetry.outbox().oldest(Sink::Eval, 0, 1).unwrap()[0];
        assert_eq!(trace.attempts, 0);
    }

    #[test]
    fn a_trace_the_evaluation_system_reports_an_error_for_stays_queued_then_is_dropped() {
        let only_eval = Config {
            posthog: None,
            ..both_sinks()
        };
        let telemetry = telemetry(only_eval, Some(true));
        telemetry.trace(&question(), || None).unwrap();
        telemetry.trace(&question(), || None).unwrap();

        // The first trace is refused inside a 200; the second is taken.
        let network = Scripted::answering(vec![ok(r#"{"error":"pipeline failed"}"#)]);
        let pass = block_on(telemetry.drain(&network)).unwrap();
        assert_eq!(pass.delivered, 1);
        let left = telemetry.outbox().oldest(Sink::Eval, 0, 10).unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].attempts, 1);

        // Refused every time, it is given up on in the end.
        for _ in 1..sender::MAX_ATTEMPTS {
            let refusing = Scripted::answering(vec![ok(r#"{"error":"pipeline failed"}"#)]);
            block_on(telemetry.drain(&refusing)).unwrap();
        }
        assert_eq!(telemetry.outbox().depth().unwrap().eval, 0);
    }

    #[test]
    fn nothing_in_a_reply_is_kept() {
        let only_eval = Config {
            posthog: None,
            ..both_sinks()
        };
        let telemetry = telemetry(only_eval, Some(true));
        telemetry.trace(&question(), || None).unwrap();
        let grading = Scripted::answering(vec![ok(r#"{"grade":"A","notes":"well cited"}"#)]);
        let pass = block_on(telemetry.drain(&grading)).unwrap();
        // The pass reports a count and nothing else, and the outbox is empty.
        assert_eq!(
            pass,
            sender::Pass {
                delivered: 1,
                is_unreachable: false
            }
        );
        assert_eq!(telemetry.outbox().depth().unwrap(), Depth::default());
    }
}
