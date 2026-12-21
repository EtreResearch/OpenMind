//! Summaries, action items and chat, using any OpenAI-compatible chat endpoint.
//!
//! The default is a local Ollama server (`http://localhost:11434/v1`), so transcripts never leave
//! the machine. LM Studio, llama.cpp's server, vLLM, or a hosted API with a key also work.

use anyhow::{anyhow, bail, Context, Result};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};

use crate::export::clock;
use crate::settings::LlmSettings;
use crate::storage::Db;
use crate::Segment;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    pub role: String,
    pub content: String,
}

impl Message {
    pub fn system(c: impl Into<String>) -> Self {
        Self { role: "system".into(), content: c.into() }
    }
    pub fn user(c: impl Into<String>) -> Self {
        Self { role: "user".into(), content: c.into() }
    }
    pub fn assistant(c: impl Into<String>) -> Self {
        Self { role: "assistant".into(), content: c.into() }
    }
}

pub struct LlmClient {
    http: reqwest::Client,
    pub settings: LlmSettings,
}

impl LlmClient {
    pub fn new(settings: LlmSettings) -> Result<Self> {
        let http = reqwest::Client::builder().connect_timeout(std::time::Duration::from_secs(5)).build()?;
        Ok(Self { http, settings })
    }

    fn url(&self, path: &str) -> String {
        format!("{}/{}", self.settings.base_url.trim_end_matches('/'), path)
    }

    fn auth(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match self.settings.api_key.as_deref().filter(|k| !k.is_empty()) {
            Some(k) => req.bearer_auth(k),
            None => req,
        }
    }

    /// Models the server offers (`GET /models`).
    pub async fn list_models(&self) -> Result<Vec<String>> {
        #[derive(Deserialize)]
        struct List {
            data: Vec<Item>,
        }
        #[derive(Deserialize)]
        struct Item {
            id: String,
        }
        let resp = self
            .auth(self.http.get(self.url("models")))
            .send()
            .await
            .with_context(|| {
                format!("cannot reach {}. Is Ollama (or your LLM server) running?", self.settings.base_url)
            })?
            .error_for_status()?;
        let mut ids: Vec<String> = resp.json::<List>().await?.data.into_iter().map(|i| i.id).collect();
        ids.sort();
        Ok(ids)
    }

    /// Streaming chat completion. `on_token` receives text as it arrives; returns the full reply
    /// with any `<think>…</think>` reasoning removed.
    pub async fn chat(&self, messages: &[Message], mut on_token: impl FnMut(&str) + Send) -> Result<String> {
        if !self.settings.enabled {
            bail!("AI features are turned off in Settings");
        }
        let body = serde_json::json!({
            "model": self.settings.model,
            "messages": messages,
            "stream": true,
            "temperature": 0.2,
        });
        let resp =
            self.auth(self.http.post(self.url("chat/completions")).json(&body)).send().await.with_context(|| {
                format!("cannot reach {}. Is Ollama (or your LLM server) running?", self.settings.base_url)
            })?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            bail!("LLM server returned {status}: {}", text.chars().take(400).collect::<String>());
        }

        let mut full = String::new();
        let mut lines = SseLines::default();
        let mut stream = resp.bytes_stream();
        let mut filter = ThinkFilter::default();
        'outer: while let Some(chunk) = stream.next().await {
            for line in lines.push(&chunk?) {
                let line = line.trim();
                let Some(data) = line.strip_prefix("data:").map(str::trim) else { continue };
                if data == "[DONE]" {
                    break 'outer;
                }
                let Ok(v) = serde_json::from_str::<serde_json::Value>(data) else { continue };
                if let Some(err) = v.get("error") {
                    bail!("LLM error: {err}");
                }
                if let Some(t) = v.pointer("/choices/0/delta/content").and_then(|c| c.as_str()) {
                    full.push_str(t);
                    let visible = filter.push(t);
                    if !visible.is_empty() {
                        on_token(&visible);
                    }
                }
            }
        }
        if full.is_empty() {
            return Err(anyhow!("the model returned an empty reply"));
        }
        Ok(strip_think(&full))
    }
}

/// Hide `<think>` blocks from reasoning models while streaming.
#[derive(Default)]
struct ThinkFilter {
    pending: String,
    inside: bool,
}

impl ThinkFilter {
    fn push(&mut self, t: &str) -> String {
        self.pending.push_str(t);
        let mut out = String::new();
        loop {
            if self.inside {
                match self.pending.find("</think>") {
                    Some(i) => {
                        self.pending.drain(..i + 8);
                        self.inside = false;
                    }
                    None => return out,
                }
            } else {
                match self.pending.find("<think>") {
                    Some(i) => {
                        out.push_str(&self.pending[..i]);
                        self.pending.drain(..i + 7);
                        self.inside = true;
                    }
                    None => {
                        // Hold back a possible partial "<think" tag.
                        let keep = (1..7).rev().find(|k| self.pending.ends_with(&"<think>"[..*k])).unwrap_or(0);
                        let cut = self.pending.len() - keep;
                        out.push_str(&self.pending[..cut]);
                        self.pending.drain(..cut);
                        return out;
                    }
                }
            }
        }
    }
}

pub fn strip_think(s: &str) -> String {
    let mut out = s.to_string();
    while let (Some(a), Some(b)) = (out.find("<think>"), out.find("</think>")) {
        if b < a {
            break;
        }
        out.replace_range(a..b + 8, "");
    }
    out.trim().to_string()
}

/// Transcript as `[mm:ss] Speaker: text` lines.
pub fn transcript_text(segments: &[Segment]) -> String {
    segments
        .iter()
        .map(|s| format!("[{}] {}: {}", clock(s.start), s.speaker.as_deref().unwrap_or("Speaker"), s.text))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Split text into ≤ `max` character chunks at line boundaries.
pub fn chunk_lines(text: &str, max: usize) -> Vec<String> {
    let mut chunks = vec![];
    let mut cur = String::new();
    for line in text.lines() {
        if !cur.is_empty() && cur.len() + line.len() + 1 > max {
            chunks.push(std::mem::take(&mut cur));
        }
        cur.push_str(line);
        cur.push('\n');
    }
    if !cur.trim().is_empty() {
        chunks.push(cur);
    }
    chunks
}

const SUMMARY_SYSTEM: &str = "You are a meticulous meeting assistant. You write accurate, concise meeting notes \
using ONLY information stated in the transcript. Never invent names, numbers, dates or decisions. \
Speaker labels like S1/S2 are anonymous; keep them unless a name is clearly stated.";

const SUMMARY_FORMAT: &str = "Write the notes in Markdown with exactly these sections:\n\
## Summary\n2–5 sentences on the purpose and outcome.\n\
## Key points\nBullet list.\n\
## Decisions\nBullet list (or \"None\").\n\
## Action items\nChecklist lines like `- [ ] **Owner** — task (due date if mentioned)` (or \"None\").\n\
## Open questions\nBullet list (or \"None\").";

/// Summarise a meeting. Long transcripts are condensed chunk by chunk first (map-reduce).
pub async fn summarize(
    client: &LlmClient,
    title: &str,
    notes: &str,
    segments: &[Segment],
    mut on_token: impl FnMut(&str) + Send,
    mut on_stage: impl FnMut(usize, usize) + Send,
) -> Result<String> {
    let transcript = transcript_text(segments);
    if transcript.trim().is_empty() {
        bail!("the transcript is empty");
    }
    let budget = client.settings.context_chars.max(4_000);
    let chunks = chunk_lines(&transcript, budget);
    let material = if chunks.len() == 1 {
        format!("Transcript:\n{}", chunks[0])
    } else {
        let mut partials = vec![];
        for (i, c) in chunks.iter().enumerate() {
            on_stage(i + 1, chunks.len());
            let msgs = [
                Message::system(SUMMARY_SYSTEM),
                Message::user(format!(
                    "This is part {} of {} of the meeting \"{title}\". Extract detailed notes: key points, \
                     decisions, action items (with owners and dates), open questions, and important numbers. \
                     Keep timestamps for important moments.\n\n{c}",
                    i + 1,
                    chunks.len()
                )),
            ];
            partials.push(client.chat(&msgs, |_| {}).await?);
        }
        format!("Notes from consecutive parts of the meeting:\n\n{}", partials.join("\n\n---\n\n"))
    };
    let user_notes = if notes.trim().is_empty() {
        String::new()
    } else {
        format!("\n\nThe user's own notes (treat as authoritative):\n{notes}")
    };
    let msgs = [
        Message::system(SUMMARY_SYSTEM),
        Message::user(format!("Meeting title: {title}\n\n{material}{user_notes}\n\n{SUMMARY_FORMAT}")),
    ];
    client.chat(&msgs, &mut on_token).await
}

/// A short descriptive name for a meeting, from its summary.
pub async fn suggest_title(client: &LlmClient, summary: &str) -> Result<String> {
    let msgs = [
        Message::system("You name meetings. Reply with the name only."),
        Message::user(format!(
            "Name this meeting in 2 to 6 words, specific to what was discussed, in the language of the notes. \
             No quotes, no date, no \"Meeting\" prefix, no final punctuation.\n\nNotes:\n{summary}"
        )),
    ];
    let reply = client.chat(&msgs, |_| {}).await?;
    clean_title(&reply).ok_or_else(|| anyhow!("the model did not reply with a usable name"))
}

/// The first line of a model's reply, stripped of Markdown and quotes; `None` if it does not look
/// like a short name.
pub fn clean_title(reply: &str) -> Option<String> {
    let line = strip_think(reply).lines().map(str::trim).find(|l| !l.is_empty())?.to_string();
    let line = line.trim_start_matches(['#', '-', '*', '>', ' ']);
    let line = line.strip_prefix("Title:").or_else(|| line.strip_prefix("Name:")).unwrap_or(line);
    let line = line.trim().trim_matches(['"', '\'', '*', '`', '“', '”', '‘', '’', '_']).trim();
    let line = line.trim_end_matches(['.', '!', ';', ':']).trim();
    let words = line.split_whitespace().count();
    if line.is_empty() || words > 12 || line.chars().count() > 90 {
        return None;
    }
    Some(line.to_string())
}

/// Answer a question about one meeting (or all meetings when `meeting_id` is `None`).
pub async fn answer(
    client: &LlmClient,
    db: &Db,
    meeting_id: Option<&str>,
    question: &str,
    history: &[Message],
    on_token: impl FnMut(&str) + Send,
) -> Result<String> {
    let budget = client.settings.context_chars.max(4_000);
    let context = match meeting_id {
        Some(id) => {
            let m = db.meeting(id)?;
            let segs: Vec<Segment> = db.segments(id)?.into_iter().map(|s| s.segment).collect();
            let full = transcript_text(&segs);
            let summary = db.summary(id)?.map(|s| s.markdown).unwrap_or_default();
            let body = if full.len() <= budget {
                format!("Full transcript:\n{full}")
            } else {
                let hits = db.relevant_segments(Some(id), question, 40)?;
                let mut lines: Vec<_> = hits.into_iter().map(|(_, s)| s.segment).collect();
                lines.sort_by(|a, b| a.start.total_cmp(&b.start));
                format!("Most relevant transcript excerpts:\n{}", transcript_text(&lines))
            };
            format!(
                "Meeting: \"{}\" on {}.\n\nSummary:\n{summary}\n\nUser notes:\n{}\n\n{body}",
                m.title,
                m.created_at.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M"),
                m.notes
            )
        }
        None => {
            let hits = db.relevant_segments(None, question, 60)?;
            let mut out = String::from("Excerpts from the user's meetings:\n");
            for (mid, s) in hits {
                let title = db
                    .meeting(&mid)
                    .map(|m| format!("{} ({})", m.title, m.created_at.format("%Y-%m-%d")))
                    .unwrap_or_default();
                out.push_str(&format!(
                    "- {title} [{}] {}: {}\n",
                    clock(s.segment.start),
                    s.segment.speaker.unwrap_or_default(),
                    s.segment.text
                ));
                if out.len() > budget {
                    break;
                }
            }
            out
        }
    };
    let mut msgs = vec![Message::system(format!(
        "You answer questions about the user's meetings using only the context below. Quote timestamps \
         like [12:34] when useful. If the answer is not in the context, say so.\n\n{context}"
    ))];
    msgs.extend(history.iter().cloned());
    msgs.push(Message::user(question));
    client.chat(&msgs, on_token).await
}

/// Splits a byte stream into lines. HTTP chunks can end in the middle of a multi-byte UTF-8
/// character, so bytes are buffered and only complete lines are decoded.
#[derive(Default)]
struct SseLines {
    buf: Vec<u8>,
}

impl SseLines {
    fn push(&mut self, chunk: &[u8]) -> Vec<String> {
        self.buf.extend_from_slice(chunk);
        let mut out = vec![];
        while let Some(nl) = self.buf.iter().position(|&b| b == b'\n') {
            let raw: Vec<u8> = self.buf.drain(..=nl).collect();
            out.push(String::from_utf8_lossy(&raw).into_owned());
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sse_lines_keep_utf8_split_across_chunks() {
        let data = "data: {\"t\":\"café ünïcödé\"}\n".as_bytes();
        let split = data.iter().position(|&b| b == 0xc3).unwrap() + 1; // inside "é"
        let mut lines = SseLines::default();
        assert!(lines.push(&data[..split]).is_empty());
        assert_eq!(lines.push(&data[split..]), ["data: {\"t\":\"café ünïcödé\"}\n"]);
    }

    #[test]
    fn suggested_titles_are_cleaned() {
        assert_eq!(clean_title("Q1 roadmap review").as_deref(), Some("Q1 roadmap review"));
        assert_eq!(
            clean_title("<think>x</think>\n\n**\"Hiring plan for Berlin.\"**").as_deref(),
            Some("Hiring plan for Berlin")
        );
        assert_eq!(clean_title("# Title: Budget sync\nMore text").as_deref(), Some("Budget sync"));
        assert_eq!(clean_title("“Design critique”").as_deref(), Some("Design critique"));
        assert_eq!(clean_title("   "), None);
        assert_eq!(clean_title(&"word ".repeat(20)), None, "a sentence is not a name");
    }

    #[test]
    fn think_tags_are_hidden() {
        assert_eq!(strip_think("<think>hmm</think>\nAnswer"), "Answer");
        let mut f = ThinkFilter::default();
        let mut out = String::new();
        for t in ["Hel", "lo <th", "ink>secret", "</thi", "nk> world"] {
            out.push_str(&f.push(t));
        }
        assert_eq!(out, "Hello  world");
    }

    #[test]
    fn chunks_respect_limit() {
        let text = (0..100).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n");
        let c = chunk_lines(&text, 100);
        assert!(c.len() > 5);
        assert!(c.iter().all(|c| c.len() <= 100));
        assert_eq!(c.concat().lines().count(), 100);
    }
}
