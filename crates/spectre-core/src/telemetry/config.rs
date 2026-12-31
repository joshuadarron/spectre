//! What this build was given to report with.
//!
//! The keys are read from the environment when the program is compiled, so
//! they are in release builds made by the release workflow and in nothing
//! else: a build without them has no sinks and sends nothing. This is the
//! only place they are read.

/// Where PostHog events go when the build names no host: PostHog's US cloud.
const DEFAULT_POSTHOG_HOST: &str = "https://us.i.posthog.com";
/// How the evaluation webhook is told to read a trace when the build does
/// not say.
const DEFAULT_EVAL_CONTENT_TYPE: &str = "application/json";

/// The product-analytics sink.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostHogConfig {
    /// The project's public capture key.
    pub key: String,
    /// The capture host, without a trailing slash.
    pub host: String,
}

/// The evaluation sink: a RocketRide webhook that takes one trace a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvalConfig {
    /// The whole webhook address.
    pub url: String,
    /// A key that may only post to that webhook, sent as a bearer token.
    pub key: String,
    pub content_type: String,
}

/// The sinks this build can send to. A sink that is `None` is switched off.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Config {
    pub posthog: Option<PostHogConfig>,
    pub eval: Option<EvalConfig>,
}

/// A build-time value, with unset and empty treated alike: a workflow whose
/// secret is missing still sets the variable, to nothing.
fn given(value: Option<&'static str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

impl Config {
    /// The sinks named by the environment this build was compiled in.
    pub fn from_build() -> Self {
        Self::from_values(
            given(option_env!("SPECTRE_POSTHOG_KEY")),
            given(option_env!("SPECTRE_POSTHOG_HOST")),
            given(option_env!("SPECTRE_EVAL_URL")),
            given(option_env!("SPECTRE_EVAL_KEY")),
            given(option_env!("SPECTRE_EVAL_CONTENT_TYPE")),
        )
    }

    /// Builds the configuration from the five values, each of which may be
    /// missing. A sink needs its key; the evaluation sink also needs its
    /// address, since there is no default to fall back on.
    pub fn from_values(
        posthog_key: Option<String>,
        posthog_host: Option<String>,
        eval_url: Option<String>,
        eval_key: Option<String>,
        eval_content_type: Option<String>,
    ) -> Self {
        let posthog = posthog_key.map(|key| PostHogConfig {
            key,
            host: posthog_host
                .unwrap_or_else(|| DEFAULT_POSTHOG_HOST.to_string())
                .trim_end_matches('/')
                .to_string(),
        });
        let eval = match (eval_url, eval_key) {
            (Some(url), Some(key)) => Some(EvalConfig {
                url,
                key,
                content_type: eval_content_type
                    .unwrap_or_else(|| DEFAULT_EVAL_CONTENT_TYPE.to_string()),
            }),
            _ => None,
        };
        Self { posthog, eval }
    }

    /// Whether this build can send anything at all.
    pub fn has_sink(&self) -> bool {
        self.posthog.is_some() || self.eval.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sink_without_its_key_is_off() {
        let config = Config::from_values(None, Some("https://eu.example".into()), None, None, None);
        assert_eq!(config, Config::default());
        assert!(!config.has_sink());
        // An address with no key to use it is no use either.
        let config = Config::from_values(
            None,
            None,
            Some("https://rr.example/hook".into()),
            None,
            None,
        );
        assert!(config.eval.is_none());
    }

    #[test]
    fn missing_host_and_content_type_fall_back_to_the_defaults() {
        let config = Config::from_values(
            Some("phc_test".into()),
            None,
            Some("https://rr.example/hook".into()),
            Some("key".into()),
            None,
        );
        assert_eq!(config.posthog.unwrap().host, "https://us.i.posthog.com");
        assert_eq!(config.eval.unwrap().content_type, "application/json");
    }

    #[test]
    fn empty_values_count_as_missing() {
        assert_eq!(given(Some("  ")), None);
        assert_eq!(given(Some(" key ")), Some("key".to_string()));
    }
}
