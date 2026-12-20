use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::json;

const ATTEMPTS: u32 = 4;

#[derive(Debug, Clone, Serialize)]
pub struct Message {
    role: &'static str,
    content: String,
}

impl Message {
    pub fn system(content: impl Into<String>) -> Self {
        Self { role: "system", content: content.into() }
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self { role: "user", content: content.into() }
    }

    pub fn assistant(content: impl Into<String>) -> Self {
        Self { role: "assistant", content: content.into() }
    }
}

pub struct Reply {
    pub text: String,
    /// The model Nexus routed this call to.
    pub model: String,
    pub time: Duration,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    /// The reply ran into the token limit, so its end is missing.
    pub cut_off: bool,
}

#[derive(Deserialize)]
struct Completion {
    model: String,
    choices: Vec<Choice>,
    usage: Option<Usage>,
}

#[derive(Deserialize)]
struct Choice {
    message: Content,
    finish_reason: Option<String>,
}

#[derive(Deserialize)]
struct Content {
    content: Option<String>,
}

#[derive(Default, Deserialize)]
struct Usage {
    prompt_tokens: u64,
    #[serde(default)]
    completion_tokens: u64,
}

pub struct Nexus {
    pub http: reqwest::Client,
    pub base_url: String,
    pub key: String,
    pub max_tokens: u32,
}

impl Nexus {
    pub async fn ask(&self, messages: &[Message]) -> Result<Reply> {
        let start = Instant::now();
        let body = json!({"model": "auto", "messages": messages, "max_tokens": self.max_tokens});
        let mut attempt = 1;
        let completion = loop {
            let (error, transient) = match self.send(&body).await {
                Ok(response) if response.status().is_success() => {
                    let text = response.text().await.context("the Nexus reply was cut off")?;
                    break serde_json::from_str::<Completion>(&text)
                        .with_context(|| format!("unexpected Nexus reply: {text}"))?;
                }
                Ok(response) => {
                    let status = response.status();
                    let transient = status.is_server_error() || matches!(status.as_u16(), 408 | 429);
                    (format!("{status}: {}", response.text().await.unwrap_or_default()), transient)
                }
                Err(err) => (format!("{:#}", anyhow::Error::from(err)), true),
            };
            if !transient || attempt == ATTEMPTS {
                bail!("Nexus call failed after {attempt} attempt(s): {error}");
            }
            eprintln!("  Nexus: {error}, trying again");
            tokio::time::sleep(Duration::from_secs(1 << attempt)).await;
            attempt += 1;
        };
        let usage = completion.usage.unwrap_or_default();
        let choice = completion.choices.into_iter().next().context("the Nexus reply has no choices")?;
        Ok(Reply {
            cut_off: choice.finish_reason.as_deref() == Some("length"),
            text: choice.message.content.unwrap_or_default(),
            model: completion.model,
            time: start.elapsed(),
            prompt_tokens: usage.prompt_tokens,
            completion_tokens: usage.completion_tokens,
        })
    }

    async fn send(&self, body: &serde_json::Value) -> reqwest::Result<reqwest::Response> {
        self.http
            .post(format!("{}/chat/completions", self.base_url))
            .bearer_auth(&self.key)
            .json(body)
            .send()
            .await
    }
}
