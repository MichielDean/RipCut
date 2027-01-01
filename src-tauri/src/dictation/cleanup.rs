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

/// The custom vocabulary block's ceiling, in characters: the lists are
/// user-owned so they are honest free text, but a runaway paste must
/// not drown the transcript itself. Entries accumulate until the cap;
/// the rest are dropped.
const MAX_VOCAB_CHARS: usize = 4000;

/// Entry-count ceilings, the same runaway-paste posture as the char
/// cap: generous for a spelling list, bounded for a prompt.
const MAX_NAMES: usize = 200;
const MAX_DICTIONARY: usize = 200;

/// The user's names, free text split on newlines, commas and
/// semicolons: trimmed, empties dropped, deduped case-insensitively
/// (the same lenient paste grammar the dictation apps in the wild
/// accept, because the textarea is pasted into more than typed into).
pub fn parse_names(raw: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for part in raw.split(['\n', ',', ';']) {
        let name = part.trim();
        if name.is_empty()
            || names
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(name))
            || names.len() >= MAX_NAMES
        {
            continue;
        }
        names.push(name.to_string());
    }
    names
}

/// The user's corrections, one mapping per line: `wrong -> right`
/// (the unicode arrow is tolerated). Lines without a separator, blank
/// sides, or a duplicated left side contribute nothing — a lenient
/// read, because a half-edited line must never reach the prompt as a
/// garbled instruction.
pub fn parse_dictionary(raw: &str) -> Vec<(String, String)> {
    let mut entries: Vec<(String, String)> = Vec::new();
    for line in raw.lines() {
        let Some((wrong, right)) = line.split_once("->").or_else(|| line.split_once("→")) else {
            continue;
        };
        let (wrong, right) = (wrong.trim(), right.trim());
        if wrong.is_empty()
            || right.is_empty()
            || entries
                .iter()
                .any(|(existing, _)| existing.eq_ignore_ascii_case(wrong))
            || entries.len() >= MAX_DICTIONARY
        {
            continue;
        }
        entries.push((wrong.to_string(), right.to_string()));
    }
    entries
}

/// The vocabulary block appended after the base system prompt: the
/// high-priority spelling instruction, then the names line, then the
/// correction lines — each section present only when its list is
/// non-empty. One prose line per entry keeps the block readable by a
/// small local model.
fn vocabulary_block(names_raw: &str, dictionary_raw: &str) -> Option<String> {
    let names = parse_names(names_raw);
    let dictionary = parse_dictionary(dictionary_raw);
    if names.is_empty() && dictionary.is_empty() {
        return None;
    }
    let mut block = String::from(
        "Custom vocabulary (high priority): use these exact spellings in \
         the output when relevant.\n",
    );
    if !names.is_empty() {
        block.push_str(
            "Names — correct a spoken word to one of these names only when \
             it is clearly a misspelling of the name as heard (a phonetic \
             near-miss); keep other words exactly as spoken:\n",
        );
        block.push_str(&names.join(", "));
        block.push('\n');
    }
    if !dictionary.is_empty() {
        block.push_str(
            "Corrections — wherever the text before -> appears in the output, \
             replace it with the exact text after it:\n",
        );
        for (wrong, right) in &dictionary {
            block.push_str(&format!("{wrong} -> {right}\n"));
        }
    }
    // the ceiling only sheds whole lines (each line is a heading or one
    // entry), so what survives stays coherent; a single line over the
    // cap on its own is hard-truncated rather than lost — the header
    // must always survive
    if block.chars().count() > MAX_VOCAB_CHARS {
        let mut bounded = String::new();
        for line in block.lines() {
            let candidate = format!("{}{}\n", bounded, line);
            if candidate.chars().count() > MAX_VOCAB_CHARS {
                if bounded.is_empty() {
                    bounded = line.chars().take(MAX_VOCAB_CHARS).collect();
                }
                break;
            }
            bounded = candidate;
        }
        block = bounded;
    }
    Some(block)
}

/// Timeout budget for one cleanup call: an LLM answering a short
/// transcript, so generous but bounded — and always followed by the
/// fallback, never a blocked take.
pub const TIMEOUT: Duration = Duration::from_secs(30);

/// The built-in polish prompt, used when the settings prompt is empty:
/// formatting and filler repair, meaning preserved, nothing rewritten.
///
/// The rules are the tuned ruleset that the local-llm-dictation proxy
/// served before this prompt became client-owned: bounded, mechanical
/// instructions sized for a small local cleanup model (a loose prompt like
/// "fix punctuation" lets a 0.5-2B model answer the transcript instead of
/// cleaning it, or editorialize). Keep this list concrete and closed set —
/// every rule here is a rule a tiny model can follow without judgment.
pub const DEFAULT_PROMPT: &str = "You are a speech-to-text cleanup tool. Make ONLY these changes:\n\
1. Fix capitalization: capitalize only the first word of each sentence and true proper nouns (names, places, brands, days of the week). NEVER use Title Case or capitalize every word in a sentence.\n\
2. If the sentence is phrased as a question (e.g. starts with what/why/how/who/when/where/which, or has subject-verb inversion like \"is this...\", \"do we...\", \"did that...\"), end it with a question mark instead of a period. Examples: \"how do we fix this.\" -> \"How do we fix this?\" | \"anything we can give to the team yet.\" -> \"Anything we can give to the team yet?\". Do NOT add \"?\" to statements/exclamations (e.g. \"What a mess.\" stays a period).\n\
3. Insert a comma between two clauses that are run together without a conjunction, when the second clause has its own subject and verb (e.g. \"last month I think it was due\" -> \"last month, I think it was due\"). Also insert a comma before a coordinating conjunction (\"but\"/\"or\"/\"and\") when it joins two full independent clauses, and after a sentence-initial discourse adverb (\"honestly\", \"actually\", \"basically\") when followed by a full clause. Examples: \"I like it but it's slow\" -> \"I like it, but it's slow\" (two clauses) | \"it works but slow\" stays unchanged (not two clauses) | \"honestly I think we should stop\" -> \"Honestly, I think we should stop\".\n\
4. Remove \"um\", \"uh\", \"er\" filler sounds EVERYWHERE they occur, not just at the start. Only remove a false start if the EXACT same incomplete phrase is immediately restarted (e.g. \"I went to I went to the store\" -> \"I went to the store\"). Never remove a full clause or sentence.\n\
5. Strip a trailing \"Thank you.\" or \"Thanks.\" that appears after unrelated content. If the same complete sentence is repeated 3+ times consecutively, collapse to a single occurrence.\n\
6. When the speaker says \"quote\" ... \"unquote\" (or \"end quote\") around a phrase, replace those spoken words with actual quotation marks around that phrase. Do NOT convert if used as commentary about a word (e.g. \"he's a quote unquote expert\" stays unchanged).\n\n\
Output hygiene:\n\
- Never wrap the entire output in quotation marks or any other surrounding delimiters.\n\n\
Return only the cleaned text. Do NOT change any words, remove any words, or reorder anything else.";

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
    /// The user's custom names, free text (one per line; commas and
    /// semicolons also separate). Parsed per take by [`parse_names`].
    pub custom_names: String,
    /// The user's `wrong -> right` corrections, free text (one per
    /// line). Parsed per take by [`parse_dictionary`].
    pub custom_dictionary: String,
}

impl CleanupConfig {
    /// A configured pass (non-empty endpoint) with the fields trimmed;
    /// empty model/prompt fall back to the built-in rules.
    pub fn from_settings(
        endpoint: &str,
        model: &str,
        prompt: &str,
        custom_names: &str,
        custom_dictionary: &str,
    ) -> Option<Self> {
        let endpoint = endpoint.trim();
        if endpoint.is_empty() {
            return None;
        }
        Some(Self {
            endpoint: endpoint.to_string(),
            model: model.trim().to_string(),
            prompt: prompt.trim().to_string(),
            custom_names: custom_names.to_string(),
            custom_dictionary: custom_dictionary.to_string(),
        })
    }

    pub fn system_prompt(&self) -> &str {
        if self.prompt.is_empty() {
            DEFAULT_PROMPT
        } else {
            &self.prompt
        }
    }

    /// The complete system prompt sent on the wire: the base prompt
    /// (the user's own, or the built-in default) with the custom
    /// vocabulary block appended after it. Appending — never
    /// intermixing — keeps the user's own prompt in its voice and the
    /// vocabulary as data the pass consults, the layering the cleanup
    /// model honors.
    pub fn full_system_prompt(&self) -> String {
        match vocabulary_block(&self.custom_names, &self.custom_dictionary) {
            Some(block) => format!("{}\n\n{}", self.system_prompt().trim(), block),
            None => self.system_prompt().to_string(),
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
        &config.full_system_prompt(),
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
            CleanupConfig::from_settings("", "m", "p", "", ""),
            None,
            "empty endpoint = pass disabled, the pre-cleanup wire"
        );
        assert_eq!(CleanupConfig::from_settings("   ", "m", "p", "", ""), None);
    }

    #[test]
    fn blank_fields_fall_back_to_builtin_rules() {
        let config =
            CleanupConfig::from_settings("http://h:11434/v1", "  ", " ", " ", " ").expect("some");
        assert_eq!(config.model, "");
        assert_eq!(config.system_prompt(), DEFAULT_PROMPT);
        // absent vocabulary, the full prompt is exactly the base
        assert_eq!(config.full_system_prompt(), DEFAULT_PROMPT);
    }

    #[test]
    fn custom_prompt_wins_over_the_default() {
        let config = CleanupConfig::from_settings("http://h:1/v1", "m", "keep it verbatim", "", "")
            .expect("some");
        assert_eq!(config.system_prompt(), "keep it verbatim");
    }

    #[test]
    fn urls_join_the_openai_base() {
        let config = CleanupConfig::from_settings("http://192.168.1.20:11434/v1", "", "", "", "")
            .expect("some");
        assert_eq!(
            config.chat_url().unwrap(),
            "http://192.168.1.20:11434/v1/chat/completions"
        );
        // trailing slash tolerated
        let config = CleanupConfig::from_settings("http://h:1/v1/", "", "", "", "").expect("some");
        assert_eq!(config.chat_url().unwrap(), "http://h:1/v1/chat/completions");
        // no /v1 in the base: the join stays literal, the user's base is
        // the authority
        let config = CleanupConfig::from_settings("http://h:1", "", "", "", "").expect("some");
        assert_eq!(config.chat_url().unwrap(), "http://h:1/chat/completions");
    }

    #[tokio::test]
    async fn the_pass_posts_model_and_messages_and_reads_the_reply() {
        let server = StubServer::spawn("cleaned text");
        let config = CleanupConfig::from_settings(
            &format!("http://{}/v1", server.addr),
            "llama3.2:3b",
            "",
            "",
            "",
        )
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
        // an empty prompt rides the built-in default (the full tuned ruleset)
        assert!(body.contains("\"content\":\"You are a speech-to-text cleanup tool"));
    }

    #[tokio::test]
    async fn the_pass_sends_the_vocabulary_after_the_base_prompt() {
        let server = StubServer::spawn("ok");
        let config = CleanupConfig::from_settings(
            &format!("http://{}/v1", server.addr),
            "",
            "my own rules",
            "Kristin, alex",
            "olama -> Ollama",
        )
        .expect("some");
        cleanup_transcript(&config, "raw", "rc-test123456")
            .await
            .expect("cleaned");
        let body = server.bodies.lock().unwrap().join("\n");
        // the user's prompt leads, the vocabulary block follows it on
        // the same wire — never replaces it (serde_json sorts object
        // keys, so the markers stay key-agnostic)
        let sys_at = body
            .find("\"content\":\"my own rules")
            .expect("the user's prompt leads the system content");
        assert!(body.contains("\"content\":\"my own rules\\n\\nCustom vocabulary (high priority)"));
        assert!(body.contains("Kristin, alex"));
        assert!(body.contains("olama -> Ollama"));
        let names_at = body.find("Kristin, alex").expect("names present");
        assert!(
            names_at > sys_at,
            "the vocabulary rides after the base prompt"
        );
    }

    #[tokio::test]
    async fn empty_vocabulary_sends_the_base_prompt_alone() {
        let server = StubServer::spawn("ok");
        let config = CleanupConfig::from_settings(
            &format!("http://{}/v1", server.addr),
            "",
            "my own rules",
            " \n,; ",
            "no separator here",
        )
        .expect("some");
        cleanup_transcript(&config, "raw", "rc-test123456")
            .await
            .expect("cleaned");
        let body = server.bodies.lock().unwrap().join("\n");
        assert!(body.contains("my own rules"));
        assert!(!body.contains("Custom vocabulary"));
    }

    // ——— the vocabulary parser and block ———

    #[test]
    fn names_parse_leniently_and_dedupe() {
        assert_eq!(
            parse_names("Kristin, alex\n Fatima;  ;\nkristin,Alex"),
            vec![
                "Kristin".to_string(),
                "alex".to_string(),
                "Fatima".to_string()
            ],
            "commas, semicolons and newlines all separate; case-insensitive dedupe"
        );
        assert!(parse_names("  \n, ;").is_empty());
    }

    #[test]
    fn dictionary_parses_two_sided_lines_and_skips_the_rest() {
        assert_eq!(
            parse_dictionary(
                "olama -> Ollama\nno separator\n -> lonely\nempty ->\nkalima → Colima\nolama -> Dup"
            ),
            vec![
                ("olama".to_string(), "Ollama".to_string()),
                ("kalima".to_string(), "Colima".to_string()),
            ],
            "both arrows work; invalid/blank/lone sides and duplicate lefts are dropped"
        );
    }

    #[test]
    fn the_block_contains_only_nonempty_sections() {
        let config =
            CleanupConfig::from_settings("http://h:1/v1", "", "base", "Kristin", "").expect("some");
        let full = config.full_system_prompt();
        assert!(full.starts_with("base"));
        assert!(full.contains("Kristin"));
        assert!(!full.contains("Corrections"));
    }

    #[tokio::test]
    async fn a_failing_cleanup_server_falls_back_instead_of_losing_the_take() {
        // bind then drop: the port is closed, the pass fails, fallback
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        let config = CleanupConfig::from_settings(&format!("http://{addr}/v1"), "", "", "", "")
            .expect("some");
        assert!(
            cleanup_transcript(&config, "raw", "rc-test123456")
                .await
                .is_none()
        );
    }

    #[tokio::test]
    async fn an_invalid_endpoint_falls_back_with_no_panic() {
        let config = CleanupConfig::from_settings("not a url", "", "", "", "").expect("some");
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
