//! Talking to a model through an OpenAI-style chat completions API (llama.cpp server,
//! or any compatible server such as Ollama's `/v1`).

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use futures::StreamExt;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}

impl ChatMessage {
    pub fn system(c: impl Into<String>) -> Self {
        Self {
            role: "system".into(),
            content: c.into(),
        }
    }
    pub fn user(c: impl Into<String>) -> Self {
        Self {
            role: "user".into(),
            content: c.into(),
        }
    }
    pub fn assistant(c: impl Into<String>) -> Self {
        Self {
            role: "assistant".into(),
            content: c.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompletionRequest {
    pub messages: Vec<ChatMessage>,
    pub max_tokens: u32,
    pub temperature: f32,
}

impl CompletionRequest {
    pub fn new(messages: Vec<ChatMessage>, max_tokens: u32) -> Self {
        Self {
            messages,
            max_tokens,
            temperature: 0.7,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Completion {
    pub text: String,
    pub completion_tokens: u32,
    pub prompt_tokens: u32,
}

/// Token callback used while streaming.
pub type OnToken<'a> = &'a (dyn Fn(&str) + Send + Sync);

/// Anything that can answer a chat request.
#[async_trait]
pub trait LlmEngine: Send + Sync {
    /// Name of the model behind this engine (registry id or server model name).
    fn model_name(&self) -> String;
    async fn complete(&self, req: &CompletionRequest) -> Result<Completion>;
    /// Streamed variant; the default just calls `complete` and emits once.
    async fn complete_stream(
        &self,
        req: &CompletionRequest,
        on_token: OnToken<'_>,
    ) -> Result<Completion> {
        let c = self.complete(req).await?;
        on_token(&c.text);
        Ok(c)
    }
}

pub type SharedEngine = Arc<dyn LlmEngine>;

/// OpenAI-compatible HTTP engine.
#[derive(Clone)]
pub struct HttpEngine {
    base_url: String,
    model: String,
    client: reqwest::Client,
}

impl HttpEngine {
    /// `base_url` like `http://127.0.0.1:8080/v1`.
    pub fn new(base_url: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            model: model.into(),
            client: reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(5))
                .build()
                .expect("http client"),
        }
    }

    fn body(&self, req: &CompletionRequest, stream: bool) -> serde_json::Value {
        let mut b = serde_json::json!({
            "model": self.model,
            "messages": req.messages,
            "max_tokens": req.max_tokens,
            "temperature": req.temperature,
            "stream": stream,
            // Reasoning models must answer directly: workers never return chain of thought.
            "reasoning_effort": "none",
        });
        if stream {
            b["stream_options"] = serde_json::json!({ "include_usage": true });
        }
        b
    }
}

#[derive(Deserialize)]
struct ChatResponse {
    choices: Vec<Choice>,
    #[serde(default)]
    usage: Option<Usage>,
}
#[derive(Deserialize)]
struct Choice {
    #[serde(default)]
    message: Option<RespMessage>,
    #[serde(default)]
    delta: Option<RespMessage>,
}
#[derive(Deserialize, Default)]
struct RespMessage {
    #[serde(default)]
    content: Option<String>,
}
#[derive(Deserialize, Clone, Copy, Default)]
struct Usage {
    #[serde(default)]
    prompt_tokens: u32,
    #[serde(default)]
    completion_tokens: u32,
}

#[async_trait]
impl LlmEngine for HttpEngine {
    fn model_name(&self) -> String {
        self.model.clone()
    }

    async fn complete(&self, req: &CompletionRequest) -> Result<Completion> {
        let resp = self
            .client
            .post(format!("{}/chat/completions", self.base_url))
            .json(&self.body(req, false))
            .send()
            .await
            .context("model server unreachable")?;
        if !resp.status().is_success() {
            let s = resp.status();
            let t = resp.text().await.unwrap_or_default();
            bail!(
                "model server returned {s}: {}",
                t.chars().take(300).collect::<String>()
            );
        }
        let r: ChatResponse = resp.json().await.context("bad completion response")?;
        let text = r
            .choices
            .into_iter()
            .next()
            .and_then(|c| c.message)
            .and_then(|m| m.content)
            .unwrap_or_default();
        let u = r.usage.unwrap_or_default();
        Ok(Completion {
            completion_tokens: if u.completion_tokens > 0 {
                u.completion_tokens
            } else {
                estimate_tokens(&text)
            },
            prompt_tokens: u.prompt_tokens,
            text: strip_think(&text),
        })
    }

    async fn complete_stream(
        &self,
        req: &CompletionRequest,
        on_token: OnToken<'_>,
    ) -> Result<Completion> {
        let resp = self
            .client
            .post(format!("{}/chat/completions", self.base_url))
            .json(&self.body(req, true))
            .send()
            .await
            .context("model server unreachable")?;
        if !resp.status().is_success() {
            let s = resp.status();
            let t = resp.text().await.unwrap_or_default();
            bail!(
                "model server returned {s}: {}",
                t.chars().take(300).collect::<String>()
            );
        }
        let mut stream = resp.bytes_stream();
        let mut buf = String::new();
        let mut text = String::new();
        let mut usage = Usage::default();
        let mut think = ThinkFilter::default();
        'outer: while let Some(chunk) = stream.next().await {
            buf.push_str(&String::from_utf8_lossy(&chunk?));
            while let Some(pos) = buf.find('\n') {
                let line = buf[..pos].trim().to_string();
                buf.drain(..=pos);
                let Some(data) = line.strip_prefix("data:") else {
                    continue;
                };
                let data = data.trim();
                if data == "[DONE]" {
                    break 'outer;
                }
                let Ok(r) = serde_json::from_str::<ChatResponse>(data) else {
                    continue;
                };
                if let Some(u) = r.usage {
                    usage = u;
                }
                for c in r.choices {
                    if let Some(piece) = c.delta.and_then(|d| d.content) {
                        let visible = think.push(&piece);
                        if !visible.is_empty() {
                            on_token(&visible);
                            text.push_str(&visible);
                        }
                    }
                }
            }
        }
        let tail = think.finish();
        if !tail.is_empty() {
            on_token(&tail);
            text.push_str(&tail);
        }
        Ok(Completion {
            completion_tokens: if usage.completion_tokens > 0 {
                usage.completion_tokens
            } else {
                estimate_tokens(&text)
            },
            prompt_tokens: usage.prompt_tokens,
            text: text.trim().to_string(),
        })
    }
}

/// Rough token estimate (about 4 characters per token) for budgets and counters.
pub fn estimate_tokens(text: &str) -> u32 {
    ((text.chars().count() as f64) / 4.0).ceil() as u32
}

/// Remove `<think>…</think>` blocks some reasoning models emit.
pub fn strip_think(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(s) = rest.find("<think>") {
        out.push_str(&rest[..s]);
        match rest[s..].find("</think>") {
            Some(e) => rest = &rest[s + e + "</think>".len()..],
            None => {
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out.trim().to_string()
}

/// Streaming version of [`strip_think`].
#[derive(Default)]
struct ThinkFilter {
    inside: bool,
    pending: String,
}

impl ThinkFilter {
    fn finish(&mut self) -> String {
        if self.inside {
            String::new()
        } else {
            std::mem::take(&mut self.pending)
        }
    }

    fn push(&mut self, piece: &str) -> String {
        self.pending.push_str(piece);
        let mut out = String::new();
        loop {
            if self.inside {
                if let Some(e) = self.pending.find("</think>") {
                    self.pending.drain(..e + "</think>".len());
                    self.inside = false;
                } else {
                    // keep a tail in case the closing tag is split
                    let keep = self.pending.len().min(8);
                    let cut = floor_char(&self.pending, self.pending.len() - keep);
                    self.pending.drain(..cut);
                    return out;
                }
            } else if let Some(s) = self.pending.find("<think>") {
                out.push_str(&self.pending[..s]);
                self.pending.drain(..s + "<think>".len());
                self.inside = true;
            } else {
                // emit all but a possible partial "<think" at the end
                let keep = (1..=6)
                    .rev()
                    .find(|k| {
                        self.pending.len() >= *k
                            && "<think>".starts_with(
                                &self.pending[floor_char(&self.pending, self.pending.len() - k)..],
                            )
                    })
                    .unwrap_or(0);
                let cut = floor_char(&self.pending, self.pending.len() - keep);
                out.push_str(&self.pending[..cut]);
                self.pending.drain(..cut);
                return out;
            }
        }
    }
}

fn floor_char(s: &str, mut i: usize) -> usize {
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// Measure tokens/sec by generating for about `duration` (20 s in the app).
pub async fn benchmark(engine: &dyn LlmEngine, duration: Duration) -> Result<f64> {
    let req = CompletionRequest {
        messages: vec![ChatMessage::user(
            "Write a long, detailed essay about the history of bread, in plain prose.",
        )],
        max_tokens: 256,
        temperature: 0.7,
    };
    let start = Instant::now();
    let mut tokens = 0u64;
    let mut gen_time = Duration::ZERO;
    while start.elapsed() < duration {
        let t = Instant::now();
        let c = engine.complete(&req).await?;
        gen_time += t.elapsed();
        tokens += c.completion_tokens as u64;
        if c.completion_tokens == 0 {
            break;
        }
    }
    if gen_time.is_zero() || tokens == 0 {
        bail!("benchmark produced no tokens");
    }
    Ok(tokens as f64 / gen_time.as_secs_f64())
}

/// A scripted engine for tests and demos: answers with a closure.
pub struct FnEngine<F>
where
    F: Fn(&CompletionRequest) -> Result<String> + Send + Sync,
{
    pub name: String,
    pub f: F,
    pub delay: Duration,
}

#[async_trait]
impl<F> LlmEngine for FnEngine<F>
where
    F: Fn(&CompletionRequest) -> Result<String> + Send + Sync,
{
    fn model_name(&self) -> String {
        self.name.clone()
    }
    async fn complete(&self, req: &CompletionRequest) -> Result<Completion> {
        if !self.delay.is_zero() {
            tokio::time::sleep(self.delay).await;
        }
        let text = (self.f)(req)?;
        Ok(Completion {
            completion_tokens: estimate_tokens(&text),
            prompt_tokens: 0,
            text,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{routing::post, Json, Router};

    #[test]
    fn think_is_stripped() {
        assert_eq!(strip_think("<think>hmm</think>Hello"), "Hello");
        assert_eq!(strip_think("A<think>x</think>B<think>y"), "AB");
        let mut f = ThinkFilter::default();
        let mut out = String::new();
        for p in ["He", "llo <thi", "nk>secret</th", "ink> world"] {
            out.push_str(&f.push(p));
        }
        out.push_str(&f.finish());
        assert_eq!(out, "Hello  world");
    }

    async fn mock_server() -> String {
        let app = Router::new().route(
            "/v1/chat/completions",
            post(|Json(body): Json<serde_json::Value>| async move {
                let last = body["messages"].as_array().unwrap().last().unwrap()["content"].as_str().unwrap().to_string();
                if body["stream"].as_bool() == Some(true) {
                    let mut s = String::new();
                    for w in ["echo", ": ", &last] {
                        s.push_str(&format!("data: {}\n\n", serde_json::json!({"choices":[{"delta":{"content":w}}]})));
                    }
                    s.push_str(&format!("data: {}\n\n", serde_json::json!({"choices":[],"usage":{"prompt_tokens":3,"completion_tokens":5}})));
                    s.push_str("data: [DONE]\n\n");
                    s.into_response_text()
                } else {
                    serde_json::json!({"choices":[{"message":{"content":format!("<think>x</think>echo: {last}")}}],"usage":{"prompt_tokens":3,"completion_tokens":5}}).to_string().into_response_text()
                }
            }),
        );
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        format!("http://{addr}/v1")
    }

    trait IntoText {
        fn into_response_text(
            self,
        ) -> ([(axum::http::header::HeaderName, &'static str); 1], String);
    }
    impl IntoText for String {
        fn into_response_text(
            self,
        ) -> ([(axum::http::header::HeaderName, &'static str); 1], String) {
            (
                [(axum::http::header::CONTENT_TYPE, "application/json")],
                self,
            )
        }
    }

    #[tokio::test]
    async fn http_engine_complete_and_stream() {
        let base = mock_server().await;
        let e = HttpEngine::new(base, "m");
        let req = CompletionRequest::new(vec![ChatMessage::user("hi")], 16);
        let c = e.complete(&req).await.unwrap();
        assert_eq!(c.text, "echo: hi");
        assert_eq!(c.completion_tokens, 5);
        let toks = std::sync::Mutex::new(vec![]);
        let c = e
            .complete_stream(&req, &|t| toks.lock().unwrap().push(t.to_string()))
            .await
            .unwrap();
        assert_eq!(c.text, "echo: hi");
        assert!(toks.lock().unwrap().len() >= 2);
    }
}
