//! Cloud generation through any OpenAI-compatible chat completions API
//! (OpenAI, OpenRouter, Groq, Gemini, DeepSeek, Mistral, LM Studio, Ollama, …).

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};

use super::prompts::Prompt;
use super::Cancelled;

/// A known provider. `Custom` (empty `base_url`) lets the user enter any endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudPreset {
    pub id: &'static str,
    pub name: &'static str,
    pub base_url: &'static str,
    /// Where to create an API key, shown in Settings.
    pub keys_url: &'static str,
}

impl std::fmt::Display for CloudPreset {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name)
    }
}

pub const CUSTOM_PRESET_ID: &str = "custom";

pub const PRESETS: &[CloudPreset] = &[
    CloudPreset {
        id: "openai",
        name: "OpenAI",
        base_url: "https://api.openai.com/v1",
        keys_url: "https://platform.openai.com/api-keys",
    },
    CloudPreset {
        id: "openrouter",
        name: "OpenRouter",
        base_url: "https://openrouter.ai/api/v1",
        keys_url: "https://openrouter.ai/keys",
    },
    CloudPreset {
        id: "groq",
        name: "Groq",
        base_url: "https://api.groq.com/openai/v1",
        keys_url: "https://console.groq.com/keys",
    },
    CloudPreset {
        id: "gemini",
        name: "Google Gemini",
        base_url: "https://generativelanguage.googleapis.com/v1beta/openai",
        keys_url: "https://aistudio.google.com/apikey",
    },
    CloudPreset {
        id: "deepseek",
        name: "DeepSeek",
        base_url: "https://api.deepseek.com/v1",
        keys_url: "https://platform.deepseek.com/api_keys",
    },
    CloudPreset {
        id: "mistral",
        name: "Mistral",
        base_url: "https://api.mistral.ai/v1",
        keys_url: "https://console.mistral.ai/api-keys",
    },
    CloudPreset {
        id: CUSTOM_PRESET_ID,
        name: "Custom (OpenAI-compatible URL)",
        base_url: "",
        keys_url: "",
    },
];

pub fn preset(id: &str) -> Option<&'static CloudPreset> {
    PRESETS.iter().find(|p| p.id == id)
}

/// Everything needed to call a provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudConfig {
    pub base_url: String,
    pub model: String,
    /// Optional: local OpenAI-compatible servers usually don't need one.
    pub api_key: Option<String>,
}

impl CloudConfig {
    fn url(&self, path: &str) -> String {
        format!("{}/{path}", self.base_url.trim_end_matches('/'))
    }

    fn request(
        &self,
        client: &reqwest::Client,
        method: reqwest::Method,
        path: &str,
    ) -> reqwest::RequestBuilder {
        let request = client.request(method, self.url(path));
        match self.api_key.as_deref().filter(|k| !k.is_empty()) {
            Some(key) => request.bearer_auth(key),
            None => request,
        }
    }
}

fn client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .build()?)
}

/// Lists the model ids the provider offers (`GET /models`), sorted.
pub async fn list_models(config: &CloudConfig) -> Result<Vec<String>> {
    let response = config
        .request(&client()?, reqwest::Method::GET, "models")
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .context("Couldn't reach the provider")?;
    let body = checked_body(response).await?;
    let value: Value = serde_json::from_str(&body).context("Unexpected /models response")?;
    let mut ids: Vec<String> = value["data"]
        .as_array()
        .or_else(|| value["models"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|m| m["id"].as_str().or_else(|| m["name"].as_str()))
        .map(|id| id.trim_start_matches("models/").to_string())
        .collect();
    ids.sort();
    ids.dedup();
    Ok(ids)
}

/// The request for one streamed chat turn. Only the universally supported fields: some newer
/// models reject `max_tokens`/`temperature`, and the prompts already ask for short answers.
/// Cloudflare Workers AI is the exception: many of its models stop at 256 tokens unless given a
/// limit, and its thinking models spend the whole reply reasoning unless told not to.
fn chat_body(config: &CloudConfig, prompt: &Prompt) -> Value {
    let mut body = json!({
        "model": config.model,
        "stream": true,
        "messages": [
            { "role": "system", "content": prompt.system },
            { "role": "user", "content": prompt.user },
        ],
    });
    if config.base_url.contains("api.cloudflare.com") {
        body["max_tokens"] = json!(prompt.max_tokens);
        body["chat_template_kwargs"] = json!({ "enable_thinking": false });
    }
    body
}

/// Runs one chat turn, streaming pieces to `on_text`, and returns the full reply.
pub async fn generate(
    config: &CloudConfig,
    prompt: &Prompt,
    cancel: &AtomicBool,
    mut on_text: impl FnMut(&str),
) -> Result<String> {
    if config.model.trim().is_empty() {
        bail!("Pick a model for the cloud provider in Settings");
    }
    let body = chat_body(config, prompt);
    let client = client()?;
    // A busy provider sometimes drops the stream while the model is still reasoning, before a
    // word of the answer: that is asked again. One dropped after the answer began keeps what
    // came, as asking again would show the answer twice.
    let mut drops = 0;
    loop {
        let streamed = stream_reply(config, &client, &body, cancel, &mut on_text).await?;
        let answer = super::without_thinking(&streamed.reply);
        if streamed.complete || !answer.is_empty() || drops == MAX_DROPPED_STREAMS {
            return Ok(answer);
        }
        drops += 1;
    }
}

/// How many times a stream dropped before its answer began is asked again.
const MAX_DROPPED_STREAMS: usize = 2;

/// What came back from one request.
struct Streamed {
    reply: String,
    /// Whether the provider said it was done, rather than the stream just ending.
    complete: bool,
}

/// One request, waiting through rate limits, and its streamed reply.
async fn stream_reply(
    config: &CloudConfig,
    client: &reqwest::Client,
    body: &Value,
    cancel: &AtomicBool,
    on_text: &mut impl FnMut(&str),
) -> Result<Streamed> {
    let mut retries = RETRY_WAITS.iter();
    let mut response = loop {
        let response = config
            .request(client, reqwest::Method::POST, "chat/completions")
            .json(body)
            .send()
            .await
            .context("Couldn't reach the provider")?;
        let status = response.status().as_u16();
        if response.status().is_success() {
            break response;
        }
        // Rate limits and overloaded servers usually clear within seconds: wait and ask again,
        // as long as the provider asks for a reasonable wait and the allowance isn't used up.
        let suggested = retry_after(&response);
        let body = response.text().await.unwrap_or_default();
        let message = error_message(&body);
        if matches!(status, 429 | 503) && !allowance_used_up(&message) {
            if let Some(&wait) = retries.next() {
                let wait = suggested.unwrap_or(wait);
                if wait <= MAX_RETRY_WAIT {
                    wait_unless_cancelled(wait, cancel).await?;
                    continue;
                }
            }
        }
        return Err(failure(status, &message));
    };

    let mut reply = String::new();
    let mut complete = false;
    // Server-sent events: `data: {json}` lines; chunks can split lines and UTF-8 characters.
    let mut buffer: Vec<u8> = Vec::new();
    loop {
        if cancel.load(Ordering::Relaxed) {
            bail!(Cancelled);
        }
        let chunk = tokio::time::timeout(Duration::from_secs(120), response.chunk())
            .await
            .map_err(|_| anyhow!("The provider stopped responding"))??;
        let Some(chunk) = chunk else { break };
        buffer.extend_from_slice(&chunk);

        while let Some(newline) = buffer.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = buffer.drain(..=newline).collect();
            let line = String::from_utf8_lossy(&line);
            let Some(data) = line.trim().strip_prefix("data:") else {
                continue;
            };
            let data = data.trim();
            if data == "[DONE]" {
                return Ok(Streamed {
                    reply,
                    complete: true,
                });
            }
            let event: Value = match serde_json::from_str(data) {
                Ok(event) => event,
                Err(_) => continue,
            };
            if let Some(message) = event["error"]["message"].as_str() {
                bail!("Provider error: {message}");
            }
            let choice = &event["choices"][0];
            if choice["finish_reason"].is_string() {
                complete = true;
            }
            if is_reasoning(&choice["delta"]) {
                continue;
            }
            if let Some(piece) = choice["delta"]["content"].as_str() {
                if !piece.is_empty() {
                    on_text(piece);
                    reply.push_str(piece);
                }
            }
        }
    }
    Ok(Streamed { reply, complete })
}

/// Whether a streamed piece is the model's reasoning rather than its answer, as Google marks
/// it. (Reasoning sent in a field of its own, such as `reasoning_content`, is never read.)
fn is_reasoning(delta: &Value) -> bool {
    delta["extra_content"]["google"]["thought"] == true
}

/// How long to wait before each new attempt after a rate limit (HTTP 429) or an overloaded
/// server (503), when the provider doesn't say.
const RETRY_WAITS: [Duration; 4] = [
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(10),
    Duration::from_secs(20),
];

/// Longer waits than this are not worth sitting through: the error is shown instead.
const MAX_RETRY_WAIT: Duration = Duration::from_secs(60);

/// The wait the provider asked for in a `Retry-After` header, in seconds.
fn retry_after(response: &reqwest::Response) -> Option<Duration> {
    let value = response.headers().get(reqwest::header::RETRY_AFTER)?;
    let seconds: f64 = value.to_str().ok()?.trim().parse().ok()?;
    (seconds.is_finite() && seconds >= 0.0).then(|| Duration::from_secs_f64(seconds))
}

/// Sleeps for `wait`, stopping early with `Cancelled` when asked to.
async fn wait_unless_cancelled(wait: Duration, cancel: &AtomicBool) -> Result<()> {
    let deadline = tokio::time::Instant::now() + wait;
    loop {
        if cancel.load(Ordering::Relaxed) {
            bail!(Cancelled);
        }
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return Ok(());
        }
        tokio::time::sleep((deadline - now).min(Duration::from_millis(200))).await;
    }
}

/// Turns `text` into speech with `POST /audio/speech` and returns the MP3 bytes.
/// `config.model` is the speech model (e.g. a `tts` model), not the chat model.
pub async fn speech(config: &CloudConfig, text: &str, voice: &str, speed: f32) -> Result<Vec<u8>> {
    if config.model.trim().is_empty() {
        bail!("Pick a speech model for the cloud provider in Settings");
    }
    let body = json!({
        "model": config.model,
        "input": text,
        "voice": voice,
        "speed": speed.clamp(0.25, 4.0),
        "response_format": "mp3",
    });
    let response = config
        .request(&client()?, reqwest::Method::POST, "audio/speech")
        .timeout(Duration::from_secs(120))
        .json(&body)
        .send()
        .await
        .context("Couldn't reach the provider")?;
    if !response.status().is_success() {
        checked_body(response).await?;
        unreachable!("checked_body errors on failure statuses");
    }
    let audio = response
        .bytes()
        .await
        .context("Failed to read speech audio")?;
    if audio.is_empty() {
        bail!("The provider returned no audio");
    }
    Ok(audio.to_vec())
}

/// Returns the body for success statuses, or an error carrying the provider's message.
async fn checked_body(response: reqwest::Response) -> Result<String> {
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    if status.is_success() {
        return Ok(body);
    }
    Err(failure(status.as_u16(), &error_message(&body)))
}

/// The provider's own words from an error body: OpenAI-style `{error: {message}}`, Gemini's
/// list form, Cloudflare's `{errors: [{message}]}` or a bare `{message}`; else the body's start.
fn error_message(body: &str) -> String {
    serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| {
            let error = if v.is_array() {
                v[0]["error"].clone()
            } else {
                v["error"].clone()
            };
            error["message"]
                .as_str()
                .or_else(|| error.as_str())
                .or_else(|| v["errors"][0]["message"].as_str())
                .or_else(|| v["message"].as_str())
                .map(str::to_string)
        })
        .unwrap_or_else(|| body.chars().take(200).collect())
}

/// Whether a rate-limit message says a daily or monthly allowance, credits or billing ran out:
/// that doesn't clear in seconds, so asking again only delays the error. A per-minute quota
/// does clear, so "quota" alone doesn't count.
fn allowance_used_up(message: &str) -> bool {
    let message = message.to_lowercase();
    [
        "daily",
        "per day",
        "per_day",
        "per-day",
        "monthly",
        "per month",
        "per_month",
        "allocation",
        "credit",
        "billing",
        "insufficient_quota",
        "current quota",
    ]
    .iter()
    .any(|sign| message.contains(sign))
}

fn failure(status: u16, message: &str) -> anyhow::Error {
    let hint = match status {
        401 | 403 => " (check your API key)",
        404 => " (check the base URL and model)",
        429 => " (rate limited or out of credits)",
        _ => "",
    };
    let status = reqwest::StatusCode::from_u16(status)
        .map_or_else(|_| status.to_string(), |s| s.to_string());
    anyhow!("{status}{hint}: {message}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// Serves one canned HTTP response per connection, written in small pieces so
    /// stream parsing has to handle events split across chunks.
    async fn fake_server(responses: Vec<String>) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            for response in responses {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = [0u8; 4096];
                let _ = socket.read(&mut request).await;
                for piece in response.as_bytes().chunks(7) {
                    socket.write_all(piece).await.unwrap();
                    socket.flush().await.unwrap();
                }
            }
        });
        format!("http://{addr}/v1")
    }

    fn http(status: &str, content_type: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    fn config(base_url: String) -> CloudConfig {
        CloudConfig {
            base_url,
            model: "test-model".into(),
            api_key: Some("sk-test".into()),
        }
    }

    fn prompt() -> Prompt {
        Prompt {
            system: "s".into(),
            user: "u".into(),
            max_tokens: 10,
        }
    }

    #[tokio::test]
    async fn streams_chat_completion_pieces() {
        let sse = "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\"}}]}\n\n\
                   data: {\"choices\":[{\"delta\":{\"content\":\"Hello\"}}]}\n\n\
                   : keep-alive comment\n\n\
                   data: {\"choices\":[{\"delta\":{\"content\":\", wörld\"}}]}\n\n\
                   data: [DONE]\n\n";
        let base = fake_server(vec![http("200 OK", "text/event-stream", sse)]).await;
        let mut pieces = Vec::new();
        let reply = generate(&config(base), &prompt(), &AtomicBool::new(false), |p| {
            pieces.push(p.to_string())
        })
        .await
        .unwrap();
        assert_eq!(reply, "Hello, wörld");
        assert_eq!(pieces, ["Hello", ", wörld"]);
    }

    #[tokio::test]
    async fn reports_provider_error_with_hint() {
        let body = r#"{"error":{"message":"Incorrect API key provided"}}"#;
        let base = fake_server(vec![http("401 Unauthorized", "application/json", body)]).await;
        let err = generate(&config(base), &prompt(), &AtomicBool::new(false), |_| {})
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("check your API key"), "{err}");
        assert!(err.contains("Incorrect API key provided"), "{err}");
    }

    #[tokio::test]
    async fn retries_after_a_rate_limit() {
        let limited = "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 0\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string();
        let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\ndata: [DONE]\n\n";
        let base = fake_server(vec![
            limited.clone(),
            limited,
            http("200 OK", "text/event-stream", sse),
        ])
        .await;
        let reply = generate(&config(base), &prompt(), &AtomicBool::new(false), |_| {})
            .await
            .unwrap();
        assert_eq!(reply, "ok");
    }

    #[tokio::test]
    async fn gives_up_when_the_provider_asks_for_a_long_wait() {
        let limited = "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 3600\r\nContent-Type: application/json\r\nContent-Length: 35\r\nConnection: close\r\n\r\n{\"error\":{\"message\":\"daily quota\"}}".to_string();
        let base = fake_server(vec![limited]).await;
        let err = generate(&config(base), &prompt(), &AtomicBool::new(false), |_| {})
            .await
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("rate limited") && err.contains("daily quota"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn a_used_up_daily_allowance_is_not_asked_again() {
        let body = r#"{"errors":[{"message":"AiError: you have used up your daily free allocation of 10,000 neurons","code":4006}],"success":false}"#;
        // Only one response is served: asking again would fail to connect instead.
        let base = fake_server(vec![http(
            "429 Too Many Requests",
            "application/json",
            body,
        )])
        .await;
        let started = std::time::Instant::now();
        let err = generate(&config(base), &prompt(), &AtomicBool::new(false), |_| {})
            .await
            .unwrap_err()
            .to_string();
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "waited before failing"
        );
        assert!(
            err.starts_with(
                "429 Too Many Requests (rate limited or out of credits): AiError: you have used up"
            ),
            "{err}"
        );
    }

    #[test]
    fn only_allowances_that_last_are_used_up() {
        assert!(allowance_used_up(
            "You exceeded your current quota, please check your plan and billing details."
        ));
        assert!(allowance_used_up(
            "Quota exceeded for metric: generate_requests_per_day"
        ));
        assert!(!allowance_used_up(
            "Quota exceeded for metric: generate_requests_per_minute"
        ));
        assert!(!allowance_used_up("Rate limit reached for requests"));
        // Groq's per-minute limit suggests upgrading, but still clears in seconds.
        assert!(!allowance_used_up(
            "Rate limit reached on tokens per minute (TPM). Upgrade to Dev Tier today"
        ));
    }

    #[tokio::test]
    async fn lists_models_sorted() {
        let body = r#"{"data":[{"id":"zeta"},{"id":"alpha"},{"id":"models/gemini-x"}]}"#;
        let base = fake_server(vec![http("200 OK", "application/json", body)]).await;
        let models = list_models(&config(base)).await.unwrap();
        assert_eq!(models, ["alpha", "gemini-x", "zeta"]);
    }

    #[tokio::test]
    async fn returns_speech_audio_bytes() {
        let response = "HTTP/1.1 200 OK\r\nContent-Type: audio/mpeg\r\nContent-Length: 4\r\nConnection: close\r\n\r\nID3x".to_string();
        let base = fake_server(vec![response]).await;
        let audio = speech(&config(base), "hello", "alloy", 1.0).await.unwrap();
        assert_eq!(audio, b"ID3x");
    }

    #[tokio::test]
    async fn requires_a_model() {
        let mut cfg = config("http://127.0.0.1:9/v1".into());
        cfg.model.clear();
        let err = generate(&cfg, &prompt(), &AtomicBool::new(false), |_| {})
            .await
            .unwrap_err();
        assert!(err.to_string().contains("Pick a model"));
    }

    #[test]
    fn reasoning_pieces_are_told_apart_from_the_answer() {
        let thought =
            json!({"content": "<thought>* Source", "extra_content": {"google": {"thought": true}}});
        assert!(is_reasoning(&thought));
        assert!(!is_reasoning(&json!({"content": "</thought>[1] Bonjour."})));
    }

    #[test]
    fn only_cloudflare_gets_a_token_limit_and_no_thinking() {
        let prompt = Prompt {
            system: "s".into(),
            user: "u".into(),
            max_tokens: 900,
        };
        let cloudflare = CloudConfig {
            base_url: "https://api.cloudflare.com/client/v4/accounts/abc/ai/v1".into(),
            model: "@cf/google/gemma-4-26b-a4b-it".into(),
            api_key: None,
        };
        let body = chat_body(&cloudflare, &prompt);
        assert_eq!(body["max_tokens"], 900);
        assert_eq!(body["chat_template_kwargs"]["enable_thinking"], false);

        let openai = CloudConfig {
            base_url: "https://api.openai.com/v1".into(),
            ..cloudflare
        };
        let body = chat_body(&openai, &prompt);
        assert!(body.get("max_tokens").is_none());
        assert!(body.get("chat_template_kwargs").is_none());
        assert_eq!(body["messages"][1]["content"], "u");
    }
}
