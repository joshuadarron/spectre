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

/// How long new items are left to gather before a pass, so a question's
/// handful of events goes out as one batch.
const GATHER: Duration = Duration::from_secs(3);
/// A pass is made this often even when nothing new was queued, to retry
/// what an earlier pass could not deliver.
const IDLE_INTERVAL: Duration = Duration::from_secs(60);
/// The wait after a sink could not be reached, doubled each time up to the
/// longest wait.
const FIRST_BACKOFF: Duration = Duration::from_secs(30);
const LONGEST_BACKOFF: Duration = Duration::from_secs(30 * 60);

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
    /// Wakes the sender when something is queued.
    wake: Notify,
    /// Held for the length of a pass, so the background sender and the
    /// flush on exit never send the same items twice.
    draining: tokio::sync::Mutex<()>,
    started: Instant,
}

impl Telemetry {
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
            wake: Notify::new(),
            draining: tokio::sync::Mutex::new(()),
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

    /// Takes on new settings. When the player has just withdrawn their
    /// agreement, everything not yet sent is thrown away with it.
    pub fn configure(&self, settings: &Settings) -> Result<()> {
        let was_sharing = self.is_sharing();
        *self
            .context
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Context::from_settings(settings);
        if was_sharing && !self.is_sharing() {
            self.outbox.clear()?;
        }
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
        self.outbox.push(Sink::PostHog, &body.to_string())?;
        self.wake.notify_one();
        Ok(())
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
            self.outbox
                .push(Sink::Eval, &serde_json::to_string(&envelope)?)?;
            self.wake.notify_one();
        }
        for (name, properties) in posthog::question_events(trace, &trace_id) {
            self.event(name, properties)?;
        }
        Ok(())
    }

    /// Makes one pass over the outbox with `transport`. Does nothing while
    /// the player is not sharing.
    pub async fn drain(&self, transport: &impl Transport) -> Result<sender::Pass> {
        let _one_at_a_time = self.draining.lock().await;
        if !self.is_sharing() {
            return Ok(sender::Pass::default());
        }
        sender::drain(&self.outbox, &self.config, transport, || self.is_sharing()).await
    }

    /// Sends what is queued for as long as the app runs: a pass shortly
    /// after anything is queued, and a retry now and then otherwise, with
    /// longer and longer waits while a sink cannot be reached.
    pub async fn run(&self, transport: &impl Transport) {
        if !self.config.has_sink() {
            return;
        }
        let mut backoff = FIRST_BACKOFF;
        loop {
            let pass = self.drain(transport).await;
            let is_unreachable = match pass {
                Ok(pass) => pass.is_unreachable,
                Err(err) => {
                    report("sending", &err);
                    true
                }
            };
            if is_unreachable {
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(LONGEST_BACKOFF);
                continue;
            }
            backoff = FIRST_BACKOFF;
            let _ = tokio::time::timeout(IDLE_INTERVAL, self.wake.notified()).await;
            tokio::time::sleep(GATHER).await;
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

/// Opens this install's telemetry from the files in the data folder.
pub fn open(settings: &Settings) -> Result<Telemetry> {
    Ok(Telemetry::new(
        Config::from_build(),
        install::install_id()?,
        Outbox::open(&paths::telemetry_outbox_file()?, Limits::default())?,
        Context::from_settings(settings),
        Machine::detect(),
    ))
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

/// Takes on changed settings, the answer to the sharing question among
/// them. Withdrawing agreement discards everything unsent.
pub fn configure(settings: &Settings) {
    let Some(telemetry) = GLOBAL.get() else {
        return;
    };
    if let Err(err) = telemetry.configure(settings) {
        report("applying settings", &err);
    }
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
