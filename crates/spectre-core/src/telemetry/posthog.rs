//! The PostHog sink: usage events, and each question as an LLM trace.
//!
//! Events go to PostHog's batch capture endpoint with plain HTTP. The
//! `posthog-rs` SDK was looked at and left out: it keeps its own in-memory
//! queue, which would be lost on exit where the outbox is not, and what is
//! needed from it is one POST.

use serde_json::{json, Map, Value};

use super::config::PostHogConfig;
use super::transport::{outcome_of_status, Outcome, Reply, Request};
use crate::trace::Trace;

/// Events sent in one request.
pub const BATCH_SIZE: usize = 50;

/// One event in the shape the batch endpoint takes. This is what is queued;
/// the project key is added only when the batch is sent, so it is never
/// written to disk.
pub fn capture(
    event: &str,
    distinct_id: &str,
    properties: Map<String, Value>,
    timestamp: &str,
) -> Value {
    json!({
        "event": event,
        "distinct_id": distinct_id,
        "properties": properties,
        "timestamp": timestamp,
    })
}

/// The request that delivers queued events, each one the JSON made by
/// [`capture`]. One that no longer parses is left out, not sent broken.
pub fn batch_request(config: &PostHogConfig, events: &[&str]) -> Request {
    let batch: Vec<Value> = events
        .iter()
        .filter_map(|event| serde_json::from_str(event).ok())
        .collect();
    Request {
        url: format!("{}/batch/", config.host),
        bearer: None,
        content_type: "application/json".to_string(),
        body: json!({ "api_key": config.key, "batch": batch }).to_string(),
    }
}

/// What became of a batch.
pub fn outcome(result: Result<Reply, String>) -> Outcome {
    match result {
        Ok(reply) => outcome_of_status(reply.status),
        Err(err) => Outcome::Unreachable(err),
    }
}

fn seconds(ms: u64) -> f64 {
    ms as f64 / 1000.0
}

/// The events one question becomes, as `(name, properties)`: what happened
/// in product terms, then the LLM trace and, when the model was called,
/// its generation. `trace_id` is the id the evaluation system gets for the
/// same question, so the two can be joined.
pub fn question_events(trace: &Trace, trace_id: &str) -> Vec<(&'static str, Value)> {
    let heard = trace.heard.as_ref();
    let recording_ms = heard.map(|heard| heard.recording_ms);
    if trace.route == "dropped" {
        // A recording that never became a question.
        return vec![(
            "recording_dropped",
            json!({
                "trace_id": trace_id,
                "reason": error_kind(trace.error.as_deref().unwrap_or_default()),
                "recording_ms": recording_ms,
            }),
        )];
    }
    let mut events = vec![(
        "question_asked",
        json!({
            "trace_id": trace_id,
            "route": trace.route,
            "spoken": heard.is_some(),
            "recording_ms": recording_ms,
            "transcribe_ms": heard.map(|heard| heard.transcribe_ms),
        }),
    )];
    let stats = trace.stats.as_ref();
    match &trace.error {
        Some(error) => events.push((
            "answer_failed",
            json!({
                "trace_id": trace_id,
                "route": trace.route,
                // The kind only: the message itself can quote the question.
                "error_kind": error_kind(error),
                "total_ms": trace.total_ms,
            }),
        )),
        None => events.push((
            "answer_shown",
            json!({
                "trace_id": trace_id,
                "route": trace.route,
                "total_ms": trace.total_ms,
                "passage_count": trace.passages.len(),
                "model": trace.model,
                "input_tokens": stats.map(|stats| stats.prompt_tokens),
                "output_tokens": stats.map(|stats| stats.reply_tokens),
            }),
        )),
    }
    events.push((
        "$ai_trace",
        json!({
            "$ai_trace_id": trace_id,
            "$ai_span_name": trace.route,
            "$ai_input_state": trace.question,
            "$ai_output_state": trace.answer,
            "$ai_latency": seconds(trace.total_ms),
            "$ai_is_error": trace.error.is_some(),
            "$ai_error": trace.error,
        }),
    ));
    let Some(model) = &trace.model else {
        // Answered from the player's notes, without the model.
        return events;
    };
    let latency_ms = match stats {
        Some(stats) => stats.load_ms + stats.prompt_ms + stats.reply_ms,
        None => trace.total_ms,
    };
    let choices: Vec<Value> = trace
        .raw_reply
        .iter()
        .map(|reply| json!({ "role": "assistant", "content": reply }))
        .collect();
    events.push((
        "$ai_generation",
        json!({
            "$ai_trace_id": trace_id,
            "$ai_model": model,
            "$ai_provider": "ollama",
            "$ai_input": trace.prompt,
            "$ai_output_choices": choices,
            "$ai_input_tokens": stats.map(|stats| stats.prompt_tokens),
            "$ai_output_tokens": stats.map(|stats| stats.reply_tokens),
            "$ai_latency": seconds(latency_ms),
            "$ai_stop_reason": stats.map(|stats| stats.stop_reason.as_str()),
            "$ai_is_error": trace.error.is_some(),
            "$ai_error": trace.error,
        }),
    ));
    events
}

/// Sorts an error message into a kind that says what went wrong without
/// carrying anything the player said or any path on their computer.
pub fn error_kind(message: &str) -> &'static str {
    let message = message.to_lowercase();
    let kinds: [(&str, &[&str]); 9] = [
        ("recording_too_short", &["shorter than the minimum"]),
        ("recording_silent", &["was silent"]),
        ("transcript_empty", &["transcript was empty"]),
        ("knowledge_base_empty", &["knowledge base is empty"]),
        ("speech_model_missing", &["speech model", "whisper"]),
        ("model_missing", &["not found", "pull"]),
        ("timeout", &["timed out", "timeout"]),
        (
            "ollama_unreachable",
            &["error sending request", "connect", "ollama"],
        ),
        ("transcription", &["transcri"]),
    ];
    for (kind, signs) in kinds {
        if signs.iter().any(|sign| message.contains(sign)) {
            return kind;
        }
    }
    "other"
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ollama::{ChatMessage, ChatStats};
    use crate::trace::Heard;

    fn answered() -> Trace {
        Trace {
            game: "phasmophobia".into(),
            question: "how fast is the revenant".into(),
            heard: Some(Heard {
                recording_ms: 2100,
                live_passes: 3,
                live_ms: 900,
                transcribe_ms: 640,
            }),
            route: "model".into(),
            model: Some("gemma3:4b".into()),
            prompt: vec![
                ChatMessage::system("be brief"),
                ChatMessage::user("how fast"),
            ],
            raw_reply: Some("Fast [1].".into()),
            stats: Some(ChatStats {
                stop_reason: "stop".into(),
                prompt_tokens: 812,
                reply_tokens: 40,
                load_ms: 0,
                prompt_ms: 500,
                reply_ms: 1500,
            }),
            answer: Some("Fast [1].".into()),
            total_ms: 2600,
            ..Trace::default()
        }
    }

    fn named<'a>(events: &'a [(&'static str, Value)], name: &str) -> &'a Value {
        &events
            .iter()
            .find(|(event, _)| *event == name)
            .unwrap_or_else(|| panic!("no {name} event"))
            .1
    }

    #[test]
    fn a_batch_carries_the_key_and_the_events_in_order() {
        let config = PostHogConfig {
            key: "phc_test".into(),
            host: "https://us.i.posthog.com".into(),
        };
        let first = capture(
            "app_started",
            "install-1",
            Map::new(),
            "2026-12-30T10:00:00.000Z",
        );
        let mut properties = Map::new();
        properties.insert("route".into(), json!("model"));
        let second = capture(
            "answer_shown",
            "install-1",
            properties,
            "2026-12-30T10:00:05.000Z",
        );
        let (first, second) = (first.to_string(), second.to_string());
        let request = batch_request(&config, &[first.as_str(), "not json", second.as_str()]);

        assert_eq!(request.url, "https://us.i.posthog.com/batch/");
        assert_eq!(request.bearer, None);
        let body: Value = serde_json::from_str(&request.body).unwrap();
        assert_eq!(body["api_key"], "phc_test");
        let batch = body["batch"].as_array().unwrap();
        assert_eq!(batch.len(), 2);
        assert_eq!(batch[0]["event"], "app_started");
        assert_eq!(batch[1]["event"], "answer_shown");
        assert_eq!(batch[1]["distinct_id"], "install-1");
        assert_eq!(batch[1]["properties"]["route"], "model");
        assert_eq!(batch[1]["timestamp"], "2026-12-30T10:00:05.000Z");
        let mut keys: Vec<&str> = batch[1]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(keys, ["distinct_id", "event", "properties", "timestamp"]);
    }

    #[test]
    fn an_answered_question_is_a_trace_and_a_generation() {
        let events = question_events(&answered(), "trace-1");
        let names: Vec<&str> = events.iter().map(|(name, _)| *name).collect();
        assert_eq!(
            names,
            [
                "question_asked",
                "answer_shown",
                "$ai_trace",
                "$ai_generation"
            ]
        );

        let asked = named(&events, "question_asked");
        assert_eq!(asked["recording_ms"], 2100);
        assert_eq!(asked["transcribe_ms"], 640);
        let shown = named(&events, "answer_shown");
        assert_eq!(shown["input_tokens"], 812);
        assert_eq!(shown["output_tokens"], 40);
        assert_eq!(shown["passage_count"], 0);

        let generation = named(&events, "$ai_generation");
        assert_eq!(generation["$ai_trace_id"], "trace-1");
        assert_eq!(generation["$ai_model"], "gemma3:4b");
        assert_eq!(generation["$ai_provider"], "ollama");
        assert_eq!(generation["$ai_input"][1]["role"], "user");
        assert_eq!(generation["$ai_output_choices"][0]["content"], "Fast [1].");
        assert_eq!(generation["$ai_input_tokens"], 812);
        assert_eq!(generation["$ai_output_tokens"], 40);
        assert_eq!(generation["$ai_latency"], 2.0);
        assert_eq!(generation["$ai_is_error"], false);
        assert!(generation["$ai_error"].is_null());
        assert_eq!(named(&events, "$ai_trace")["$ai_trace_id"], "trace-1");
    }

    #[test]
    fn a_failed_answer_reports_its_kind_and_not_its_words() {
        let mut trace = answered();
        trace.answer = None;
        trace.raw_reply = None;
        trace.stats = None;
        trace.error =
            Some("error sending request for url (http://127.0.0.1:11434/api/chat)".into());
        let events = question_events(&trace, "trace-2");
        let failed = named(&events, "answer_failed");
        assert_eq!(failed["error_kind"], "ollama_unreachable");
        assert!(!failed.to_string().contains("127.0.0.1"));
        assert_eq!(named(&events, "$ai_generation")["$ai_is_error"], true);
    }

    #[test]
    fn a_computed_answer_has_no_generation_and_a_dropped_recording_no_question() {
        let mut computed = answered();
        computed.route = "checklist".into();
        computed.model = None;
        let names: Vec<&str> = question_events(&computed, "t")
            .iter()
            .map(|(name, _)| *name)
            .collect();
        assert_eq!(names, ["question_asked", "answer_shown", "$ai_trace"]);

        let dropped = Trace {
            route: "dropped".into(),
            error: Some("recording was silent".into()),
            ..Trace::default()
        };
        let events = question_events(&dropped, "t");
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].0, "recording_dropped");
        assert_eq!(events[0].1["reason"], "recording_silent");
    }

    #[test]
    fn only_a_refusal_of_the_batch_counts_against_it() {
        let reply = |status| {
            Ok(Reply {
                status,
                body: String::new(),
            })
        };
        assert_eq!(outcome(reply(200)), Outcome::Delivered);
        assert!(matches!(outcome(reply(400)), Outcome::Refused(_)));
        assert!(matches!(outcome(reply(401)), Outcome::Unreachable(_)));
        assert!(matches!(outcome(reply(503)), Outcome::Unreachable(_)));
        assert!(matches!(
            outcome(Err("offline".into())),
            Outcome::Unreachable(_)
        ));
    }
}
