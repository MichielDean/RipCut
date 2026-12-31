//! The dictation cleanup pass: after the transcription upload resolves,
//! the transcript (the dictation server's own output) runs through an
//! OpenAI-compatible chat endpoint the user configures in settings
//! (server root + model + system prompt). Empty settings URL = the pass
//! never runs — the transcript stands as final, byte-identical to the
//! pre-cleanup wire. Any failure of a configured pass falls back to the
//! uncleaned transcript: a take is never lost to a cleanup outage (the
//! fallback contract every dictation cleaner in the wild ships).
//!
//! The URL shape is the OpenAI base convention: the user gives the base
//! and this module appends the paths — `<base>/chat/completions` for the
//! pass, `<base>/models` for discovery. Ollama and most local proxies
//! expose these under `/v1`, so the same root serves both.

use std::time::Duration;

use serde_json::Value;

/// Timeout budget for one cleanup call: an LLM answering a short
/// transcript, so generous but bounded — and always followed by the
/// fallback, never a blocked take.
pub const TIMEOUT: Duration = Duration::from_secs(30);

/// The built-in polish prompt, used when the settings prompt is empty:
/// formatting and filler repair, meaning preserved, nothing rewritten.
pub const DEFAULT_PROMPT: &str = "Clean up this dictated transcript: fix punctuation \
and capitalization, remove filler words, false starts, and spoken self-corrections \
(\"meet at 5 — no wait, 6\" becomes \"meet at 6\"). Keep the speaker's meaning and \
wording — do not add, summarize, translate, or rewrite content. Reply with only \
the cleaned text.";

/// The settings-derived cleanup target, resolved once per take so a
/// settings change applies on the very next take without a restart.
#[derive(Debug, Clone, PartialEq)]
pub struct CleanupConfig {
    /// The user's OpenAI-compatible base URL (may include `/v1`).
    pub endpoint: String,
    /// The model to request; empty = the server's default.
    pub model: String,
    /// The system prompt; empty = [`DEFAULT_PROMPT`].
    pub prompt: String,
}

impl CleanupConfig {
    /// A configured pass (non-empty endpoint) with the fields trimmed;
    /// empty model/prompt fall back to the built-in rules.
    pub fn from_settings(endpoint: &str, model: &str, prompt: &str) -> Option<Self> {
        let endpoint = endpoint.trim();
        if endpoint.is_empty() {
            return None;
        }
        Some(Self {
            endpoint: endpoint.to_string(),
            model: model.trim().to_string(),
            prompt: prompt.trim().to_string(),
        })
    }

    pub fn system_prompt(&self) -> &str {
        if self.prompt.is_empty() {
            DEFAULT_PROMPT
        } else {
            &self.prompt
        }
    }

    fn chat_url(&self) -> Result<String, String> {
        join_path(&self.endpoint, "chat/completions")
    }
}

/// Appends one path segment to a base URL. The base is the literal
/// authority (any prefix segments it carries survive intact — an
/// `http://host:11434/v1` base keeps its `/v1`); a trailing slash is
/// tolerated.
fn join_path(base: &str, path: &str) -> Result<String, String> {
    let trimmed = base.trim();
    if reqwest::Url::parse(trimmed).is_err() {
        return Err(format!("invalid cleanup endpoint {base:?}"));
    }
    Ok(format!("{}/{}", trimmed.trim_end_matches('/'), path))
}

/// One chat-completion attempt against the OpenAI-compatible endpoint:
/// the configured (or built-in) system prompt, the transcript as the
/// user turn, the model named only when the user picked one. Single
/// attempt — the caller's fallback already bought the take its text.
/// `flow` rides every request as `X-Flow-Id` so the cleanup call joins
/// its dictation's trace (one id across the pass: the proxy reads the
/// header and the cleanup lands on the same trace the upload started).
async fn chat_completion_once(
    url: &str,
    model: &str,
    system: &str,
    transcript: &str,
    flow: &str,
) -> Result<String, String> {
    // the reqwest stack needs a rustls provider installed before any
    // client builds — the transport owns the once-per-process installer
    super::transport::install_crypto_provider_once();
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(3))
        .timeout(TIMEOUT)
        .build()
        .map_err(|e| format!("cleanup client build failed: {e}"))?;
    let mut body = serde_json::json!({
        "messages": [
            {"role": "system", "content": system},
            {"role": "user", "content": transcript},
        ],
    });
    if !model.is_empty() {
        body["model"] = Value::String(model.to_string());
    }
    let resp = client
        .post(url)
        .header("X-Flow-Id", flow)
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("cleanup request failed: {e}"))?;
    let status = resp.status();
    let payload: Value = resp
        .json()
        .await
        .map_err(|e| format!("cleanup response not json (http {status}): {e}"))?;
    if !status.is_success() {
        // surface the server's own message when it carries one — the
        // 404 of a wrong /v1 path or an unknown model name should read
        // as itself, not as a bare http status
        let detail = payload
            .get("error")
            .and_then(|e| e.get("message"))
            .or_else(|| payload.get("error"))
            .and_then(|e| e.as_str())
            .unwrap_or("cleanup server answered http");
        return Err(format!("cleanup server answered http {status}: {detail}"));
    }
    let text = payload
        .pointer("/choices/0/message/content")
        .and_then(|c| c.as_str())
        .ok_or_else(|| "cleanup response missing choices[0].message.content".to_string())?;
    Ok(text.to_string())
}

/// The pass entry: runs a configured cleanup over `transcript` tagged
/// with `flow` (the take's trace id — the header lands in the cleanup
/// server's log under the same id the transcription upload used),
/// returning the cleaned text on success or `None` on any failure
/// (including "not configured"), with the failure logged — a logged
/// fallback is an honest one.
pub async fn cleanup_transcript(
    config: &CleanupConfig,
    transcript: &str,
    flow: &str,
) -> Option<String> {
    let url = match config.chat_url() {
        Ok(url) => url,
        Err(e) => {
            log::warn!("dictation cleanup: {e}");
            return None;
        }
    };
    let started = std::time::Instant::now();
    match chat_completion_once(
        &url,
        &config.model,
        config.system_prompt(),
        transcript,
        flow,
    )
    .await
    {
        Ok(text) => {
            log::info!(
                "dictation cleanup: {} ms, cleaned {} -> {} chars",
                started.elapsed().as_millis(),
                transcript.len(),
                text.len()
            );
            Some(text)
        }
        Err(e) => {
            log::warn!("dictation cleanup failed, keeping the raw transcript: {e}");
            None
        }
    }
}

/// The cleanup test-connection result (the settings page's probe):
/// a models fetch against the configured base, parsed by the same
/// tolerant reader the dictation transport uses.
#[derive(Debug, Clone, PartialEq)]
pub struct CleanupProbe {
    pub models: Vec<String>,
    pub error: Option<String>,
}

pub async fn probe_cleanup_server(endpoint: &str) -> CleanupProbe {
    // the transport owns the once-per-process rustls provider installer
    super::transport::install_crypto_provider_once();
    let url = match join_path(endpoint, "models") {
        Ok(url) => url,
        Err(e) => {
            return CleanupProbe {
                models: vec![],
                error: Some(e),
            };
        }
    };
    let client = match reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(5))
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            return CleanupProbe {
                models: vec![],
                error: Some(format!("cleanup probe client build failed: {e}")),
            };
        }
    };
    let result = async {
        let resp = client.get(url).send().await.map_err(|e| e.to_string())?;
        let resp = resp.error_for_status().map_err(|e| e.to_string())?;
        let payload: Value = resp.json().await.map_err(|e| e.to_string())?;
        Ok::<Value, String>(payload)
    }
    .await;
    match result {
        Ok(payload) => {
            // the dictation transport's shape-tolerant reader, mirrored:
            // a bare array (`["parakeet", …]`) or the OpenAI envelope
            // (`{"data":[{"id":…}]}`) both parse; anything else degrades
            // to an empty list, not a failure
            let entries = payload
                .get("data")
                .and_then(|d| d.as_array())
                .or_else(|| payload.as_array());
            let models = entries
                .map(|array| {
                    array
                        .iter()
                        .filter_map(|entry| {
                            entry.as_str().map(str::to_string).or_else(|| {
                                entry
                                    .get("id")
                                    .and_then(|id| id.as_str().map(str::to_string))
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            CleanupProbe {
                models,
                error: None,
            }
        }
        Err(e) => CleanupProbe {
            models: vec![],
            error: Some(format!("cleanup server probe failed: {e}")),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub struct StubServer {
        addr: std::net::SocketAddr,
        /// every request body the stub saw, shared with the accept loop
        bodies: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
        reply: String,
    }

    impl StubServer {
        /// One-connection stub HTTP server: answers GET or POST with the
        /// same JSON body, and records the request body it saw.
        pub fn spawn(reply: &str) -> Self {
            use std::io::{Read, Write};
            let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind stub");
            let addr = listener.local_addr().expect("stub addr");
            let bodies = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let thread_bodies = bodies.clone();
            let payload = format!(
                "{{\"choices\":[{{\"message\":{{\"content\":\"{}\"}}}}]}}",
                reply.escape_debug()
            );
            let thread_payload = payload.clone();
            std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().expect("accept");
                let mut data = Vec::new();
                let mut tmp = [0u8; 16384];
                let n = stream.read(&mut tmp).expect("stub read");
                data.extend_from_slice(&tmp[..n]);
                let body = String::from_utf8_lossy(&data).to_string();
                thread_bodies.lock().expect("stub bodies").push(body);
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{thread_payload}",
                    thread_payload.len()
                );
                stream.write_all(response.as_bytes()).expect("stub write");
            });
            Self {
                addr,
                bodies,
                reply: reply.to_string(),
            }
        }
    }

    #[test]
    fn empty_endpoint_disables_the_pass() {
        assert_eq!(
            CleanupConfig::from_settings("", "m", "p"),
            None,
            "empty endpoint = pass disabled, the pre-cleanup wire"
        );
        assert_eq!(CleanupConfig::from_settings("   ", "m", "p"), None);
    }

    #[test]
    fn blank_fields_fall_back_to_builtin_rules() {
        let config = CleanupConfig::from_settings("http://h:11434/v1", "  ", " ").expect("some");
        assert_eq!(config.model, "");
        assert_eq!(config.system_prompt(), DEFAULT_PROMPT);
    }

    #[test]
    fn custom_prompt_wins_over_the_default() {
        let config =
            CleanupConfig::from_settings("http://h:1/v1", "m", "keep it verbatim").expect("some");
        assert_eq!(config.system_prompt(), "keep it verbatim");
    }

    #[test]
    fn urls_join_the_openai_base() {
        let config =
            CleanupConfig::from_settings("http://192.168.1.20:11434/v1", "", "").expect("some");
        assert_eq!(
            config.chat_url().unwrap(),
            "http://192.168.1.20:11434/v1/chat/completions"
        );
        // trailing slash tolerated
        let config = CleanupConfig::from_settings("http://h:1/v1/", "", "").expect("some");
        assert_eq!(config.chat_url().unwrap(), "http://h:1/v1/chat/completions");
        // no /v1 in the base: the join stays literal, the user's base is
        // the authority
        let config = CleanupConfig::from_settings("http://h:1", "", "").expect("some");
        assert_eq!(config.chat_url().unwrap(), "http://h:1/chat/completions");
    }

    #[tokio::test]
    async fn the_pass_posts_model_and_messages_and_reads_the_reply() {
        let server = StubServer::spawn("cleaned text");
        let config =
            CleanupConfig::from_settings(&format!("http://{}/v1", server.addr), "llama3.2:3b", "")
                .expect("some");
        let cleaned = cleanup_transcript(&config, "um, raw text", "rc-test123456")
            .await
            .expect("cleaned");
        assert_eq!(cleaned, server.reply);
        let body = server.bodies.lock().unwrap().join("\n");
        assert!(body.contains("/v1/chat/completions"));
        assert!(body.contains("\"model\":\"llama3.2:3b\""));
        assert!(body.contains("\"content\":\"um, raw text\""));
        assert!(
            body.to_lowercase().contains("x-flow-id: rc-test123456"),
            "the cleanup request must carry the take's X-Flow-Id trace header, got: {body:.300}"
        );
        // an empty prompt rides the built-in default
        assert!(body.contains("\"content\":\"Clean up this dictated transcript"));
    }

    #[tokio::test]
    async fn a_failing_cleanup_server_falls_back_instead_of_losing_the_take() {
        // bind then drop: the port is closed, the pass fails, fallback
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        let config =
            CleanupConfig::from_settings(&format!("http://{addr}/v1"), "", "").expect("some");
        assert!(
            cleanup_transcript(&config, "raw", "rc-test123456")
                .await
                .is_none()
        );
    }

    #[tokio::test]
    async fn an_invalid_endpoint_falls_back_with_no_panic() {
        let config = CleanupConfig::from_settings("not a url", "", "").expect("some");
        // the pass resolves None through the join error — logged fallback
        assert!(
            cleanup_transcript(&config, "x", "rc-test123456")
                .await
                .is_none()
        );
    }

    // ——— the probe ———

    #[tokio::test]
    async fn probe_reads_the_openai_models_envelope() {
        // a dedicated one-request models stub: asserts the /v1/models
        // path and parses the OpenAI envelope
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 8192];
            let n = stream.read(&mut buf).unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            assert!(req.contains("/v1/models"));
            let body = "{\"data\":[{\"id\":\"llama3.2:3b\"}]}";
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).unwrap();
        });
        let probe = probe_cleanup_server(&format!("http://{addr}/v1")).await;
        assert_eq!(probe.error, None);
        assert_eq!(probe.models, vec!["llama3.2:3b".to_string()]);
    }

    #[tokio::test]
    async fn probe_fails_honestly_on_a_dead_server() {
        // bind then drop: the port is closed
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        let probe = probe_cleanup_server(&format!("http://{addr}")).await;
        assert!(probe.error.is_some());
        assert!(probe.models.is_empty());
    }
}
