//! The evaluation sink: each question's trace, handed to a RocketRide
//! webhook where answers are graded and reviewed.
//!
//! The hand-over is one way. The app posts the trace and learns only
//! whether it was taken: whatever else the reply holds is thrown away
//! unread, so nothing about how an answer was graded can reach the
//! assistant that wrote it.

use serde::Serialize;
use serde_json::Value;

use super::config::EvalConfig;
use super::machine::Machine;
use super::transport::{outcome_of_status, Outcome, Reply, Request};
use crate::trace::Trace;

/// The envelope's version, raised when its shape changes.
pub const SCHEMA: u32 = 1;

/// What is posted for one question. The field names are a contract with
/// the evaluation system: do not rename them.
#[derive(Debug, Serialize)]
pub struct Envelope<'a> {
    pub schema: u32,
    /// New for each question, and the `$ai_trace_id` of the same question
    /// in PostHog.
    pub trace_id: &'a str,
    pub install_id: &'a str,
    /// RFC 3339, UTC. Set when queued and again when actually sent.
    pub sent_at: &'a str,
    pub app_version: &'a str,
    pub game: &'a str,
    pub chat_model: &'a str,
    pub embed_model: &'a str,
    pub speech_model: &'a str,
    /// Which wording of the system prompt produced the answer.
    pub prompt_version: &'a str,
    /// Which contents of the knowledge base the answer was drawn from.
    pub kb_version: Option<&'a str>,
    pub machine: &'a Machine,
    pub trace: &'a Trace,
}

/// The request that hands over one queued envelope, stamped with the time
/// it is really being sent. An envelope that no longer parses is sent as
/// it is, for the sink to refuse.
pub fn request(config: &EvalConfig, envelope: &str, now: &str) -> Request {
    let body = match serde_json::from_str::<Value>(envelope) {
        Ok(Value::Object(mut fields)) => {
            fields.insert("sent_at".to_string(), Value::String(now.to_string()));
            Value::Object(fields).to_string()
        }
        _ => envelope.to_string(),
    };
    Request {
        url: config.url.clone(),
        bearer: Some(config.key.clone()),
        content_type: config.content_type.clone(),
        body,
    }
}

/// What became of a hand-over.
///
/// RocketRide answers 200 even when the pipeline behind the webhook failed,
/// and says so in the body with an `error` key, so success is a 2xx whose
/// body has none. The body is looked at for that key and nothing else, and
/// is not kept.
pub fn outcome(result: Result<Reply, String>) -> Outcome {
    let reply = match result {
        Ok(reply) => reply,
        Err(err) => return Outcome::Unreachable(err),
    };
    let by_status = outcome_of_status(reply.status);
    if by_status != Outcome::Delivered {
        return by_status;
    }
    let has_error = match serde_json::from_str::<Value>(&reply.body) {
        Ok(Value::Object(fields)) => fields.get("error").is_some_and(|error| !error.is_null()),
        // Not JSON, or not an object: an acknowledgement with nothing to say.
        _ => false,
    };
    if has_error {
        return Outcome::Refused("the evaluation system reported an error".to_string());
    }
    Outcome::Delivered
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> EvalConfig {
        EvalConfig {
            url: "https://rr.example/webhook".into(),
            key: "rr_key".into(),
            content_type: "application/json".into(),
        }
    }

    fn envelope_json() -> String {
        let machine = Machine {
            os: "Windows".into(),
            os_version: "10".into(),
            cpu: "Ryzen".into(),
            cores: 16,
            memory_mb: 32_000,
            gpu: None,
            screen: [2560, 1440],
            window: [440, 860],
        };
        let trace = Trace::start("phasmophobia", "how fast is the revenant", None);
        serde_json::to_string(&Envelope {
            schema: SCHEMA,
            trace_id: "trace-1",
            install_id: "install-1",
            sent_at: "2026-12-30T10:00:00.000Z",
            app_version: "0.1.1",
            game: "phasmophobia",
            chat_model: "gemma3:4b",
            embed_model: "nomic-embed-text",
            speech_model: "base.en",
            prompt_version: "0123456789ab",
            kb_version: None,
            machine: &machine,
            trace: &trace,
        })
        .unwrap()
    }

    fn keys(value: &Value) -> Vec<&str> {
        value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect()
    }

    #[test]
    fn the_envelope_has_exactly_the_agreed_fields() {
        let envelope: Value = serde_json::from_str(&envelope_json()).unwrap();
        let mut top = keys(&envelope);
        top.sort_unstable();
        assert_eq!(
            top,
            [
                "app_version",
                "chat_model",
                "embed_model",
                "game",
                "install_id",
                "kb_version",
                "machine",
                "prompt_version",
                "schema",
                "sent_at",
                "speech_model",
                "trace",
                "trace_id",
            ]
        );
        let mut machine = keys(&envelope["machine"]);
        machine.sort_unstable();
        assert_eq!(
            machine,
            [
                "cores",
                "cpu",
                "gpu",
                "memory_mb",
                "os",
                "os_version",
                "screen",
                "window"
            ]
        );
        assert_eq!(envelope["schema"], 1);
        assert!(envelope["kb_version"].is_null());
        assert!(envelope["machine"]["gpu"].is_null());
        assert_eq!(
            envelope["machine"]["screen"],
            serde_json::json!([2560, 1440])
        );
        // The trace goes in whole, exactly as it is written to disk.
        let trace = serde_json::to_value(Trace::default()).unwrap();
        let mut expected = keys(&trace);
        expected.sort_unstable();
        let mut sent = keys(&envelope["trace"]);
        sent.sort_unstable();
        assert_eq!(sent, expected);
        assert_eq!(envelope["trace"]["question"], "how fast is the revenant");
    }

    #[test]
    fn the_request_carries_the_key_and_the_time_it_was_sent() {
        let request = request(&config(), &envelope_json(), "2026-12-31T08:00:00.000Z");
        assert_eq!(request.url, "https://rr.example/webhook");
        assert_eq!(request.bearer.as_deref(), Some("rr_key"));
        assert_eq!(request.content_type, "application/json");
        let body: Value = serde_json::from_str(&request.body).unwrap();
        assert_eq!(body["sent_at"], "2026-12-31T08:00:00.000Z");
        assert_eq!(body["trace_id"], "trace-1");
    }

    #[test]
    fn an_error_inside_a_200_is_a_refusal() {
        let reply = |status, body: &str| {
            Ok(Reply {
                status,
                body: body.to_string(),
            })
        };
        assert!(matches!(
            outcome(reply(200, r#"{"error":"pipeline failed"}"#)),
            Outcome::Refused(_)
        ));
        assert_eq!(
            outcome(reply(200, r#"{"status":"OK","error":null}"#)),
            Outcome::Delivered
        );
        assert_eq!(
            outcome(reply(200, r#"{"objects":{"grade":"A"}}"#)),
            Outcome::Delivered
        );
        assert_eq!(outcome(reply(200, "")), Outcome::Delivered);
        assert_eq!(outcome(reply(202, "accepted")), Outcome::Delivered);
        assert!(matches!(outcome(reply(422, "")), Outcome::Refused(_)));
        assert!(matches!(outcome(reply(401, "")), Outcome::Unreachable(_)));
        assert!(matches!(outcome(reply(502, "")), Outcome::Unreachable(_)));
        assert!(matches!(
            outcome(Err("offline".into())),
            Outcome::Unreachable(_)
        ));
    }
}
