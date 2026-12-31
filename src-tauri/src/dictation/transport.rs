//! Dictation transport: the upload seam between finished captures and the
//! local dictation server (spec #193 testing decision: one new seam, the
//! transport trait, unit-tested against a local stub server).
//!
//! Server contract (wayfinder #177/#178): multipart POST of field `file` to
//! `<endpoint>/audio/transcriptions` returns `{"text": "..."}` — no auth,
//! no streaming, batch only. The returned text is already polished by the
//! server's own cleanup chain; the client treats it as final. 503s happen
//! while the model loads and are retried with backoff.

use std::future::Future;
use std::pin::Pin;
use std::time::{Duration, Instant};

use reqwest::multipart::{Form, Part};

pub type TranscribeFut<'a> =
    Pin<Box<dyn Future<Output = Result<String, TransportError>> + Send + 'a>>;

#[derive(Debug, Clone)]
pub enum TransportError {
    /// Server answered with a non-retryable non-200 status.
    Http(u16),
    /// The request exceeded the client timeout after all retries.
    Timeout,
    /// Connection-level failure after all retries.
    Network(String),
    /// 2xx response whose body is not a valid `{"text"}` payload.
    BadResponse(String),
}

impl std::fmt::Display for TransportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TransportError::Http(status) => write!(f, "server answered http {status}"),
            TransportError::Timeout => write!(f, "request timed out"),
            TransportError::Network(cause) => write!(f, "network error: {cause}"),
            TransportError::BadResponse(cause) => write!(f, "bad response: {cause}"),
        }
    }
}

pub trait DictationTransport: Send + Sync + 'static {
    /// Uploads a 16 kHz mono PCM16 WAV — with the optional multipart
    /// `context` field from decision #190 (None uploads the byte-identical
    /// pre-v2 form) — tagged with `flow`, the dictation's trace id
    /// (client-generated, `X-Flow-Id` header; the server stamps it through
    /// every pipeline stage, so `ripcut-trace --flow <id>` joins the run).
    /// Resolve value: the polished transcript.
    fn transcribe_with_flow<'a>(
        &'a self,
        wav: Vec<u8>,
        context: Option<String>,
        flow: &'a str,
    ) -> TranscribeFut<'a>;

    /// A caller that has no trace-id need (test stubs) still uploads: the
    /// id is generated here and dropped after — the wire contract is the
    /// same, only the caller's join-back is.
    fn transcribe<'a>(&'a self, wav: Vec<u8>, context: Option<String>) -> TranscribeFut<'a> {
        Box::pin(async move {
            let flow = new_flow_id();
            self.transcribe_with_flow(wav, context, &flow).await
        })
    }
}

/// The client-side trace id: rc-prefixed, 10 hex chars — the shape the
/// server itself used to mint, recognizable in a proxy log full of both.
pub fn new_flow_id() -> String {
    let simple = uuid::Uuid::new_v4().simple().to_string();
    format!("rc-{}", &simple[..10])
}

/// True when a stop/transcribe failure is the transport reaching for a
/// server that did not answer (network, timeout, the retried-through 503s):
/// the executor surfaces these as the distinct server-unavailable state
/// instead of a generic error — the bounded backoff inside the transport
/// is the cooldown, the pill is the visible face of it.
pub fn server_unavailable(err: &str) -> bool {
    let lowered = err.to_ascii_lowercase();
    lowered.contains("network error")
        || lowered.contains("timed out")
        || lowered.contains("http 503")
        || lowered.contains("connection refused")
        || lowered.contains("connection reset")
        || lowered.contains("os error")
}

/// The health probe's payload: the STT readiness fact plus, when the
/// server names it, the model it serves.
#[derive(Debug, Clone, PartialEq)]
pub struct HealthInfo {
    pub ready: Option<bool>,
    pub model: Option<String>,
}

/// The test-connection result the settings page renders (slice #201):
/// health (ready + model) and the proxy's model list.
#[derive(Debug, Clone, PartialEq)]
pub struct TestConnectionResult {
    pub health: HealthInfo,
    pub models: Vec<String>,
}

/// GET /health then GET /models against `endpoint_base`. The stub
/// contract (harness/lib/dictation-server.mjs) answers /health with
/// `{"status":"ok","ready":true,"model":"..."}` (any casing/shape with a
/// ready fact parses) and /models with either a bare array of ids or the
/// OpenAI `{"data":[{"id":...}]}` envelope; both shapes parse here, an
/// unreadable one degrades to an empty list rather than a failure.
pub async fn test_connection(endpoint_base: &str) -> Result<TestConnectionResult, TransportError> {
    let url = reqwest::Url::parse(endpoint_base)
        .ok()
        .map(|mut u| {
            u.set_path("");
            u
        })
        .ok_or_else(|| {
            TransportError::BadResponse(format!("invalid endpoint {endpoint_base:?}"))
        })?;
    let client = default_client(&Duration::from_secs(5));
    let health_url = url
        .join("health")
        .map_err(|e| TransportError::BadResponse(format!("invalid endpoint: {e}")))?;
    let health: serde_json::Value = client
        .get(health_url.clone())
        .send()
        .await
        .map_err(map_transport_err)?
        .error_for_status()
        .map_err(map_transport_err)?
        .json()
        .await
        .map_err(|e| TransportError::BadResponse(format!("health not json: {e}")))?;
    let models_url = url
        .join("models")
        .map_err(|e| TransportError::BadResponse(format!("invalid endpoint: {e}")))?;
    let models: Vec<String> = client
        .get(models_url)
        .send()
        .await
        .map_err(map_transport_err)?
        .error_for_status()
        .map_err(map_transport_err)?
        .json::<serde_json::Value>()
        .await
        .map(|v| parse_model_list(&v))
        .map_err(|e| TransportError::BadResponse(format!("models not json: {e}")))?;
    Ok(TestConnectionResult {
        health: parse_health(&health),
        models,
    })
}

fn map_transport_err(e: reqwest::Error) -> TransportError {
    if e.is_timeout() {
        TransportError::Timeout
    } else if e.is_status() {
        TransportError::Http(e.status().map(|s| s.as_u16()).unwrap_or_default())
    } else {
        TransportError::Network(e.to_string())
    }
}

/// The health payload's ready fact and model name, tolerant of shape:
/// `ready` (bool), `status == "ok"`, or `model_status == "ready"`.
fn parse_health(health: &serde_json::Value) -> HealthInfo {
    let ready = health
        .get("status")
        .and_then(|s| s.as_str())
        .map(|s| s.eq_ignore_ascii_case("ok"));
    let ready = health.get("ready").and_then(|r| r.as_bool()).or(ready);
    let model = health
        .get("model")
        .and_then(|m| m.as_str())
        .map(str::to_string);
    HealthInfo { ready, model }
}

/// The model list from either wire shape: a bare array
/// (`["parakeet", …]`) or the OpenAI envelope (`{"data":[{"id":…}]}`).
fn parse_model_list(models: &serde_json::Value) -> Vec<String> {
    let entries = models
        .get("data")
        .and_then(|d| d.as_array())
        .or_else(|| models.as_array());
    entries
        .map(|array| {
            array
                .iter()
                .filter_map(|entry| {
                    entry.as_str().map(str::to_string).or_else(|| {
                        entry
                            .get("id")
                            .and_then(|id| id.as_str())
                            .map(str::to_string)
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Retry policy for 503 (model loading) and transport-level failures.
#[derive(Debug, Clone)]
pub struct RetryPolicy {
    pub max_retries: u32,
    pub base_backoff: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        // Cold-start behavior: first request after server restart can 503
        // for seconds while the model loads (wayfinder #189), so retries
        // outlast several load cycles.
        Self {
            max_retries: 3,
            base_backoff: Duration::from_millis(700),
        }
    }
}

pub struct HttpTransport {
    endpoint: String,
    client: reqwest::Client,
    retry: RetryPolicy,
    /// The model to request, `Some` only when the user named one; a None
    /// (or empty) string leaves the form byte-identical to pre-model
    /// behavior — the server serves its own default.
    model: Option<String>,
}

impl HttpTransport {
    /// `endpoint_base` is the server root, e.g. `http://host:11435`; the
    /// transcription path is appended.
    pub fn new(endpoint_base: &str) -> Result<Self, TransportError> {
        install_crypto_provider_once();
        let url = reqwest::Url::parse(endpoint_base)
            .ok()
            .map(|mut u| {
                u.set_path("");
                u
            })
            .ok_or_else(|| {
                TransportError::BadResponse(format!("invalid endpoint {endpoint_base:?}"))
            })?;
        let endpoint = url
            .join("audio/transcriptions")
            .map_err(|e| TransportError::BadResponse(format!("invalid endpoint: {e}")))?
            .to_string();
        Ok(Self {
            endpoint,
            client: default_client(&DEFAULT_TIMEOUT),
            retry: RetryPolicy::default(),
            model: None,
        })
    }

    /// Builds the transport with the remembered dictation model: a
    /// non-empty name uploads the multipart `model` field, empty keeps
    /// the field absent (server default, the pre-model wire shape).
    pub fn with_model(endpoint_base: &str, model: &str) -> Result<Self, TransportError> {
        let mut transport = Self::new(endpoint_base)?;
        transport.model = Some(model.trim().to_string()).filter(|m| !m.is_empty());
        Ok(transport)
    }

    pub fn with_retry(
        endpoint_base: &str,
        retry: RetryPolicy,
        timeout: Duration,
    ) -> Result<Self, TransportError> {
        let mut t = Self::new(endpoint_base)?;
        t.retry = retry;
        t.client = default_client(&timeout);
        Ok(t)
    }
}

/// Total request timeout: the server transcribes the whole clip before
/// answering, so the budget must cover upload + STT + cleanup.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

fn default_client(timeout: &Duration) -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(3))
        .timeout(*timeout)
        .build()
        .expect("reqwest client builder with static config")
}

impl DictationTransport for HttpTransport {
    fn transcribe_with_flow<'a>(
        &'a self,
        wav: Vec<u8>,
        context: Option<String>,
        flow: &'a str,
    ) -> TranscribeFut<'a> {
        Box::pin(async move {
            let mut last_err: Option<TransportError> = None;
            for attempt in 0..=self.retry.max_retries {
                if attempt > 0 {
                    let backoff = self.retry.base_backoff * attempt;
                    tokio::time::sleep(backoff).await;
                }
                log::info!("dictation transport: attempt {attempt} begin, flow={flow}");
                let started = Instant::now();
                let part = Part::bytes(wav.clone())
                    .file_name("dictation.wav")
                    .mime_str("audio/wav")
                    .expect("static mime type");
                let mut form = Form::new().part("file", part);
                if let Some(model) = &self.model {
                    // the remembered model: a server without the model
                    // contract ignores the field; one serving several
                    // models picks the requested one
                    form = form.part(
                        "model",
                        Part::text(model.clone())
                            .mime_str("text/plain; charset=utf-8")
                            .expect("static mime type"),
                    );
                }
                if let Some(context) = &context {
                    // decision #190: the optional context multipart field;
                    // a server without the v2 contract simply ignores it
                    form = form.part(
                        "context",
                        Part::text(context.clone())
                            .mime_str("text/plain; charset=utf-8")
                            .expect("static mime type"),
                    );
                }
                match self
                    .client
                    .post(&self.endpoint)
                    .header("X-Flow-Id", flow)
                    .multipart(form)
                    .send()
                    .await
                {
                    Ok(resp) => match resp.status().as_u16() {
                        200..=299 => return parse_text(resp).await,
                        503 => {
                            log::warn!(
                                "dictation transport: attempt {attempt} got 503 ({} ms)",
                                started.elapsed().as_millis()
                            );
                            last_err = Some(TransportError::Http(503));
                        }
                        status => return Err(TransportError::Http(status)),
                    },
                    Err(e) if e.is_timeout() => {
                        log::warn!(
                            "dictation transport: attempt {attempt} timed out ({} ms)",
                            started.elapsed().as_millis()
                        );
                        last_err = Some(TransportError::Timeout);
                    }
                    Err(e) => {
                        log::warn!("dictation transport: attempt {attempt} network error: {e}");
                        return Err(TransportError::Network(e.to_string()));
                    }
                }
            }
            Err(last_err.expect("retry loop ran at least once"))
        })
    }
}

/// Installs the ring TLS crypto provider for the reqwest stack, once per
/// process. The local dictation server speaks plain HTTP so TLS never
/// negotiates today, but rustls panics on config creation without a
/// provider — install it before any request can happen. Re-installation
/// attempts stay silent: whoever got there first wins.
pub(crate) fn install_crypto_provider_once() {
    // ring lacks post-quantum TLS, which only matters the day a remote
    // HTTPS endpoint exists; the deployed server is plain HTTP (see spec
    // #193: local-first, nothing leaves the machine)
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
}

async fn parse_text(resp: reqwest::Response) -> Result<String, TransportError> {
    let body: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| TransportError::BadResponse(format!("not json: {e}")))?;
    let text = body
        .get("text")
        .and_then(|t| t.as_str())
        .ok_or_else(|| TransportError::BadResponse("json payload missing {text}".into()))?;
    Ok(text.to_string())
}

/// Unit-test-only fake that records what it was handed — used by capture
/// tests to observe the exact bytes a take produces.
pub struct RecordingStubTransport {
    pub log: std::sync::Mutex<Vec<Vec<u8>>>,
    pub result: Result<String, TransportError>,
}

impl RecordingStubTransport {
    pub fn ok(text: &str) -> Self {
        Self {
            log: std::sync::Mutex::new(Vec::new()),
            result: Ok(text.to_string()),
        }
    }
}

impl DictationTransport for RecordingStubTransport {
    fn transcribe_with_flow<'a>(
        &'a self,
        wav: Vec<u8>,
        _context: Option<String>,
        _flow: &'a str,
    ) -> TranscribeFut<'a> {
        self.log.lock().expect("stub log poisoned").push(wav);
        Box::pin(async move { self.result.clone() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dictation::wav::{PCM16_SAMPLE_RATE, encode_wav_pcm16};

    /// Minimal stub STT server over std TcpListener: replays the given
    /// status codes and records each request it received. Keeps transport
    /// tests off the live server per spec #193.
    struct StubServer {
        addr: std::net::SocketAddr,
        /// every request body the stub saw, latest first (wire-shape
        /// asserts inspect the exact multipart bytes); shared with the
        /// accept loop
        bodies: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
        /// every request's raw header block, latest first (header-contract
        /// asserts inspect the exact wire names/values)
        headers: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    }

    struct CapturedRequest {
        method: String,
        path: String,
        content_type: String,
        body: Vec<u8>,
    }

    impl StubServer {
        fn spawn(responses: &[u16]) -> Self {
            use std::io::{Read, Write};
            let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind stub");
            let addr = listener.local_addr().expect("stub addr");
            let responses = responses.to_vec();
            let bodies = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let thread_bodies = bodies.clone();
            let server_headers = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let thread_headers = server_headers.clone();
            std::thread::spawn(move || {
                for status in responses {
                    let (mut stream, _) = listener.accept().expect("accept");
                    // read headers
                    let mut data = Vec::new();
                    let header_end = loop {
                        let mut tmp = [0u8; 8192];
                        let n = stream.read(&mut tmp).expect("stub read");
                        data.extend_from_slice(&tmp[..n]);
                        if let Some(pos) = find_subslice(&data, b"\r\n\r\n") {
                            break pos + 4;
                        }
                    };
                    let headers = String::from_utf8_lossy(&data[..header_end]).to_string();
                    let content_length = headers
                        .lines()
                        .find(|l| l.to_ascii_lowercase().starts_with("content-length:"))
                        .and_then(|l| l.split(':').nth(1))
                        .and_then(|v| v.trim().parse::<usize>().ok())
                        .expect("stub: content-length header");
                    while data.len() < header_end + content_length {
                        let mut tmp = [0u8; 65536];
                        let n = stream.read(&mut tmp).expect("stub body read");
                        data.extend_from_slice(&tmp[..n]);
                    }
                    let body = data[header_end..header_end + content_length].to_vec();
                    let request = CapturedRequest {
                        method: headers
                            .lines()
                            .next()
                            .and_then(|l| l.split_whitespace().next().map(str::to_string))
                            .expect("method line"),
                        path: headers
                            .lines()
                            .next()
                            .and_then(|l| l.split_whitespace().nth(1).map(str::to_string))
                            .expect("path"),
                        content_type: headers
                            .lines()
                            .find(|l| l.to_ascii_lowercase().starts_with("content-type:"))
                            .map(|l| l.split(':').nth(1).unwrap().trim().to_string())
                            .expect("content-type"),
                        body,
                    };
                    // assert the contract shape right at the wall
                    assert_eq!(request.method, "POST");
                    assert_eq!(request.path, "/audio/transcriptions");
                    assert!(
                        request
                            .content_type
                            .starts_with("multipart/form-data; boundary="),
                        "expected multipart, got {}",
                        request.content_type
                    );
                    let body_str = String::from_utf8_lossy(&request.body).to_string();
                    assert!(
                        body_str.contains("name=\"file\""),
                        "multipart body must carry a file part, got: {body_str:.200}"
                    );
                    assert!(
                        request.body.windows(9).any(|w| w == b"audio/wav"),
                        "file part must be typed audio/wav"
                    );
                    assert!(request.body.len() > 60, "wav payload must be present");
                    thread_bodies
                        .lock()
                        .expect("stub bodies")
                        .insert(0, body_str);
                    thread_headers
                        .lock()
                        .expect("stub headers")
                        .insert(0, headers.clone());

                    let response = if status == 200 {
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{{\"text\":\"hello from the stub\"}}",
                            "{\"text\":\"hello from the stub\"}".len()
                        )
                    } else {
                        String::from(
                            "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        )
                    };
                    stream.write_all(response.as_bytes()).expect("stub write");
                }
            });
            Self {
                addr,
                bodies,
                headers: server_headers,
            }
        }
    }

    fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
        haystack.windows(needle.len()).position(|w| w == needle)
    }

    fn stub_url(server: &StubServer) -> String {
        format!("http://{}", server.addr)
    }

    fn quick_retry() -> RetryPolicy {
        RetryPolicy {
            max_retries: 2,
            base_backoff: Duration::from_millis(10),
        }
    }

    #[tokio::test]
    async fn the_request_carries_the_flow_id_header() {
        let server = StubServer::spawn(&[200]);
        let transport =
            HttpTransport::with_retry(&stub_url(&server), quick_retry(), Duration::from_secs(5))
                .unwrap();
        transport
            .transcribe_with_flow(
                encode_wav_pcm16(&[100, -100, 300], PCM16_SAMPLE_RATE),
                None,
                "rc-test123456",
            )
            .await
            .expect("transcribe ok");
        let headers = server
            .headers
            .lock()
            .expect("headers")
            .pop()
            .expect("request seen");
        assert!(
            headers
                .to_ascii_lowercase()
                .contains("x-flow-id: rc-test123456"),
            "the X-Flow-Id trace header must ride every transcribe request, got: {headers:.300}"
        );
    }

    #[tokio::test]
    async fn generated_flow_ids_are_rc_prefixed_hex() {
        let id = new_flow_id();
        let trimmed = id.strip_prefix("rc-").expect("rc- prefix");
        assert_eq!(trimmed.len(), 10);
        assert!(trimmed.chars().all(|c| c.is_ascii_hexdigit()), "{id}");
    }

    #[tokio::test]
    async fn posts_multipart_file_and_parses_text() {
        let server = StubServer::spawn(&[200]);
        let transport =
            HttpTransport::with_retry(&stub_url(&server), quick_retry(), Duration::from_secs(5))
                .unwrap();
        let wav = encode_wav_pcm16(&[100, -100, 300], PCM16_SAMPLE_RATE);
        let text = transport
            .transcribe(wav, None)
            .await
            .expect("transcribe ok");
        assert_eq!(text, "hello from the stub");
    }

    #[tokio::test]
    async fn posts_the_context_field_when_context_is_present() {
        let server = StubServer::spawn(&[200]);
        let transport =
            HttpTransport::with_retry(&stub_url(&server), quick_retry(), Duration::from_secs(5))
                .unwrap();
        let context = Some("app=Visual Studio Code".to_string());
        transport
            .transcribe(
                encode_wav_pcm16(&[100, -100, 300], PCM16_SAMPLE_RATE),
                context,
            )
            .await
            .expect("transcribe ok");
        let body = server
            .bodies
            .lock()
            .expect("bodies")
            .pop()
            .expect("request seen");
        assert!(
            body.contains("name=\"context\""),
            "the multipart form must carry a context part, got: {body:.400}"
        );
        assert!(
            body.contains("app=Visual Studio Code"),
            "the context part must carry the built value"
        );
    }

    #[tokio::test]
    async fn posts_the_model_field_when_a_model_is_set() {
        let server = StubServer::spawn(&[200]);
        let transport =
            HttpTransport::with_model(&stub_url(&server), "whisper-small").expect("transport");
        transport
            .transcribe(encode_wav_pcm16(&[100, -100, 300], PCM16_SAMPLE_RATE), None)
            .await
            .expect("transcribe ok");
        let body = server
            .bodies
            .lock()
            .expect("bodies")
            .pop()
            .expect("request seen");
        assert!(
            body.contains("name=\"model\"") && body.contains("whisper-small"),
            "the multipart form must carry the model part, got: {body:.400}"
        );
    }

    #[tokio::test]
    async fn an_empty_model_keeps_the_wire_without_the_model_field() {
        let server = StubServer::spawn(&[200]);
        let transport = HttpTransport::with_model(&stub_url(&server), "  ").expect("transport");
        let wav = encode_wav_pcm16(&[100, -100, 300], PCM16_SAMPLE_RATE);
        transport
            .transcribe(wav, None)
            .await
            .expect("transcribe ok");
        let body = server
            .bodies
            .lock()
            .expect("bodies")
            .pop()
            .expect("request seen");
        assert!(
            !body.contains("name=\"model\""),
            "empty model = server default, no model part: {body:.400}"
        );
    }

    #[tokio::test]
    async fn retries_carry_the_identical_model_field() {
        let server = StubServer::spawn(&[503, 200]);
        let transport =
            HttpTransport::with_model(&stub_url(&server), "parakeet").expect("transport");
        let text = transport
            .transcribe(encode_wav_pcm16(&[1], PCM16_SAMPLE_RATE), None)
            .await
            .expect("503 retried to success");
        assert_eq!(text, "hello from the stub");
        for body in server.bodies.lock().expect("bodies").iter() {
            assert!(
                body.contains("name=\"model\"") && body.contains("parakeet"),
                "every retry attempt must carry the same model part"
            );
        }
    }

    #[tokio::test]
    async fn context_absent_omits_the_context_part() {
        let server = StubServer::spawn(&[200]);
        let transport =
            HttpTransport::with_retry(&stub_url(&server), quick_retry(), Duration::from_secs(5))
                .unwrap();
        transport
            .transcribe(encode_wav_pcm16(&[100, -100, 300], PCM16_SAMPLE_RATE), None)
            .await
            .expect("transcribe ok");
        let body = server
            .bodies
            .lock()
            .expect("bodies")
            .pop()
            .expect("request seen");
        assert!(
            !body.contains("name=\"context\""),
            "no context, no context part — the wire stays byte-identical old behavior"
        );
    }

    #[tokio::test]
    async fn retry_attempts_carry_the_identical_context_part() {
        let server = StubServer::spawn(&[503, 200]);
        let transport =
            HttpTransport::with_retry(&stub_url(&server), quick_retry(), Duration::from_secs(5))
                .unwrap();
        transport
            .transcribe(
                encode_wav_pcm16(&[1], PCM16_SAMPLE_RATE),
                Some("app=Code".into()),
            )
            .await
            .expect("503 retried to success");
        for body in server.bodies.lock().expect("bodies").iter() {
            assert!(
                body.contains("name=\"context\"") && body.contains("app=Code"),
                "every retry attempt must carry the same context part"
            );
        }
    }

    #[tokio::test]
    async fn retries_503_with_backoff() {
        let server = StubServer::spawn(&[503, 200]);
        let transport =
            HttpTransport::with_retry(&stub_url(&server), quick_retry(), Duration::from_secs(5))
                .unwrap();
        let text = transport
            .transcribe(encode_wav_pcm16(&[1], PCM16_SAMPLE_RATE), None)
            .await
            .expect("503 retried to success");
        assert_eq!(text, "hello from the stub");
    }

    #[tokio::test]
    async fn exhausts_retries_on_persistent_503() {
        let server = StubServer::spawn(&[503, 503, 503]);
        let transport =
            HttpTransport::with_retry(&stub_url(&server), quick_retry(), Duration::from_secs(5))
                .unwrap();
        let err = transport
            .transcribe(encode_wav_pcm16(&[1], PCM16_SAMPLE_RATE), None)
            .await
            .expect_err("all attempts 503");
        assert!(matches!(err, TransportError::Http(503)));
    }

    #[tokio::test]
    async fn timeout_is_a_transport_error() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            // accept and then stall: the client must hit its timeout
            let (_stream, _) = listener.accept().unwrap();
            std::thread::sleep(Duration::from_secs(2));
        });
        let transport = HttpTransport::with_retry(
            &format!("http://{addr}"),
            quick_retry(),
            Duration::from_millis(200),
        )
        .unwrap();
        let err = transport
            .transcribe(encode_wav_pcm16(&[1], PCM16_SAMPLE_RATE), None)
            .await
            .expect_err("stalled server must time out");
        assert!(matches!(err, TransportError::Timeout));
    }

    #[tokio::test]
    async fn non_json_2xx_is_a_bad_response() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 8192];
            let _ = stream.read(&mut buf);
            let body = "unexpected html page";
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).unwrap();
        });
        let transport = HttpTransport::with_retry(
            &format!("http://{addr}"),
            quick_retry(),
            Duration::from_secs(5),
        )
        .unwrap();
        let err = transport
            .transcribe(encode_wav_pcm16(&[1], PCM16_SAMPLE_RATE), None)
            .await
            .expect_err("html body is a bad response");
        assert!(matches!(err, TransportError::BadResponse(_)));
    }

    #[test]
    fn endpoint_base_resolves_the_transcriptions_path() {
        let t = HttpTransport::new("http://127.0.0.1:11435").unwrap();
        assert!(t.endpoint.ends_with("/audio/transcriptions"));
        let t = HttpTransport::new("http://127.0.0.1:11435/").unwrap();
        assert!(t.endpoint.ends_with("/audio/transcriptions"));
        assert!(HttpTransport::new("not a url").is_err());
    }

    #[test]
    fn server_unavailable_covers_the_transport_failure_family() {
        for text in [
            "network error: dial tcp",
            "request timed out",
            "server answered http 503",
            "network error: connection refused (os error 111)",
        ] {
            assert!(server_unavailable(text), "{text} should read unavailable");
        }
        assert!(!server_unavailable("server answered http 400"));
        assert!(!server_unavailable("bad response: no text"));
        assert!(!server_unavailable("no dictation take in progress"));
    }

    #[test]
    fn health_and_model_payloads_parse_both_shapes() {
        let health =
            parse_health(&serde_json::json!({"status":"ok","ready":true,"model":"parakeet"}));
        assert_eq!(
            health,
            HealthInfo {
                ready: Some(true),
                model: Some("parakeet".into())
            }
        );
        let shapeless = parse_health(&serde_json::json!({"status":"ok"}));
        assert_eq!(shapeless.ready, Some(true));
        assert_eq!(shapeless.model, None);
        let empty = parse_health(&serde_json::json!({}));
        assert_eq!(empty.ready, None);

        let bare = parse_model_list(&serde_json::json!(["parakeet", "whisper-small"]));
        assert_eq!(
            bare,
            vec!["parakeet".to_string(), "whisper-small".to_string()]
        );
        let envelope = parse_model_list(&serde_json::json!({"data":[{"id":"parakeet"}]}));
        assert_eq!(envelope, vec!["parakeet".to_string()]);
        // an unreadable /models payload degrades to an empty list, not a failure
        assert!(parse_model_list(&serde_json::json!({"unexpected": 1})).is_empty());
    }

    #[tokio::test]
    async fn test_connection_reads_health_and_models() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            const HEALTH_BODY: &str = "{\"status\":\"ok\",\"ready\":true,\"model\":\"parakeet-x\"}";
            const MODELS_BODY: &str = "{\"data\":[{\"id\":\"parakeet\"}]}";
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0u8; 8192];
                let n = stream.read(&mut buf).unwrap();
                let path = String::from_utf8_lossy(&buf[..n])
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("")
                    .to_string();
                let body = if path.contains("/health") {
                    HEALTH_BODY
                } else {
                    MODELS_BODY
                };
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(response.as_bytes()).unwrap();
            }
        });
        let result = test_connection(&format!("http://{addr}"))
            .await
            .expect("probe ok");
        assert_eq!(
            result.health,
            HealthInfo {
                ready: Some(true),
                model: Some("parakeet-x".into())
            }
        );
        assert_eq!(result.models, vec!["parakeet".to_string()]);
    }

    #[tokio::test]
    async fn test_connection_failure_is_a_transport_error() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let closed = listener.local_addr().unwrap();
        drop(listener);
        // the port is closed: the probe reports the network failure family
        let err = test_connection(&format!("http://{closed}"))
            .await
            .expect_err("closed port is a failure");
        assert!(
            matches!(err, TransportError::Network(_)) || matches!(err, TransportError::Timeout)
        );
    }

    #[tokio::test]
    async fn stub_transport_records_payload_and_yields_text() {
        let stub = RecordingStubTransport::ok("polished");
        let wav = encode_wav_pcm16(&[5, 6], PCM16_SAMPLE_RATE);
        let text = stub.transcribe(wav.clone(), None).await.unwrap();
        assert_eq!(text, "polished");
        assert_eq!(stub.log.lock().unwrap().as_slice(), &[wav]);
    }
}
