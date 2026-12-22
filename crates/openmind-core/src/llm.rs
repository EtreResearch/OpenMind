//! Summaries, action items and chat.
//!
//! The default is an AI model that OpenMind downloads and runs itself (see [`crate::llm_server`]),
//! so transcripts never leave the machine. Any OpenAI-compatible chat endpoint works as well:
//! Ollama, LM Studio, vLLM, or a hosted API with a key.

use anyhow::{anyhow, bail, Context, Result};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

use crate::export::clock;
use crate::llm_server::{Ended, Launch, LlmServer, Session, STOPPED};
use crate::models;
use crate::paths::Paths;
use crate::settings::{LlmProvider, LlmSettings, Settings};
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

fn http() -> reqwest::ClientBuilder {
    reqwest::Client::builder().connect_timeout(std::time::Duration::from_secs(5))
}

/// Whether there is a model to write with. The built-in AI needs a download first; a server is
/// taken to have one.
pub fn has_model(settings: &LlmSettings, paths: &Paths) -> bool {
    settings.provider == LlmProvider::Server
        || models::installed_llm(paths, settings.built_in_model.as_deref()).is_some()
}

/// What the model is doing with a request.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Event<'a> {
    /// The built-in AI is loading its model into memory.
    Loading,
    /// The built-in AI has read this much of the request (0–1).
    Reading(f32),
    /// More text of the reply.
    Token(&'a str),
}

pub struct LlmClient {
    http: reqwest::Client,
    settings: LlmSettings,
    /// The AI model OpenMind runs itself; `None` when `settings` name a server.
    built_in: Option<BuiltIn>,
}

struct BuiltIn {
    model: &'static models::ModelSpec,
    server: Arc<LlmServer>,
    launch: Launch,
    /// Opened by the first request; keeps the model in memory until the client is dropped.
    session: tokio::sync::Mutex<Option<Session>>,
}

/// Where to send a request.
struct Endpoint {
    base_url: String,
    key: Option<String>,
    built_in: bool,
}

/// Transcript the built-in AI reads at once for a summary: about an hour of conversation. Reading a
/// meeting in parts takes longer and loses more.
const SUMMARY_CHARS: usize = 64_000;
/// Transcript it reads for a question. Somebody waits for the answer, so from longer meetings it
/// gets the passages that fit the question.
const ANSWER_CHARS: usize = 24_000;
/// Texts can take more tokens than expected. Requests are cut down to this before giving up.
const MIN_CHARS: usize = 2_000;

/// The request has more text than the built-in AI can take at once.
#[derive(Debug, thiserror::Error)]
#[error("the text is too long for the AI model")]
struct TooLong;

impl LlmClient {
    /// A client for the server the settings name.
    pub fn new(settings: LlmSettings) -> Result<Self> {
        Ok(Self { http: http().build()?, settings, built_in: None })
    }

    /// A client for the AI chosen in the settings: the built-in one or a server.
    pub fn from_settings(settings: &Settings, paths: &Paths, server: &Arc<LlmServer>) -> Result<Self> {
        let llm = &settings.llm;
        if llm.provider == LlmProvider::Server {
            return Self::new(llm.clone());
        }
        let model = models::installed_llm(paths, llm.built_in_model.as_deref())
            .context("no AI model is installed. Download one in Settings, under Summaries")?;
        let launch =
            Launch { model: models::llm_file(paths, model.id)?, threads: settings.num_threads, use_gpu: llm.use_gpu };
        Ok(Self {
            // Straight to the engine: a proxy set up on this computer must not see the transcript.
            http: http().no_proxy().build()?,
            settings: llm.clone(),
            built_in: Some(BuiltIn { model, server: server.clone(), launch, session: Default::default() }),
        })
    }

    /// Name of the model, as shown with the summaries it writes.
    pub fn model_name(&self) -> &str {
        self.built_in.as_ref().map_or(&self.settings.model, |ai| ai.model.name)
    }

    /// Characters of transcript to send per request: as many as the settings say to a server, and
    /// `built_in` to the built-in AI.
    fn context_chars(&self, built_in: usize) -> usize {
        self.built_in.as_ref().map_or(self.settings.context_chars.max(4_000), |_| built_in)
    }

    fn server_endpoint(&self) -> Endpoint {
        let s = &self.settings;
        Endpoint { base_url: s.base_url.clone(), key: s.api_key.clone().filter(|k| !k.is_empty()), built_in: false }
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
        let server = self.server_endpoint();
        let resp = server
            .auth(self.http.get(server.url("models")))
            .send()
            .await
            .with_context(|| server.unreachable())?
            .error_for_status()?;
        let mut ids: Vec<String> = resp.json::<List>().await?.data.into_iter().map(|i| i.id).collect();
        ids.sort();
        Ok(ids)
    }

    /// Streaming chat completion. `on_event` receives text as it arrives; returns the full reply
    /// with any `<think>…</think>` reasoning removed.
    pub async fn chat(&self, messages: &[Message], mut on_event: impl FnMut(Event) + Send) -> Result<String> {
        if !self.settings.enabled {
            bail!("AI features are turned off in Settings");
        }
        let Some(ai) = &self.built_in else {
            return self.request(&self.server_endpoint(), messages, &mut on_event).await;
        };
        let mut retried = false;
        loop {
            let endpoint = ai.endpoint(&mut on_event).await?;
            let mut replied = false;
            let result = self
                .request(&endpoint, messages, &mut |e| {
                    replied |= matches!(e, Event::Token(_));
                    on_event(e)
                })
                .await;
            if result.is_ok() {
                return result;
            }
            match ai.session.lock().await.as_ref().and_then(Session::ended) {
                None => return result,
                Some(Ended::Stopped) => bail!(STOPPED),
                // Most likely in the graphics driver. It continues without the graphics card,
                // unseen if none of the reply had been shown.
                Some(Ended::Crashed) => ai.server.crashed(&ai.launch),
            }
            if replied || retried {
                bail!("the AI engine stopped unexpectedly. Try again");
            }
            retried = true;
        }
    }

    async fn request(
        &self,
        endpoint: &Endpoint,
        messages: &[Message],
        on_event: &mut (impl FnMut(Event) + Send),
    ) -> Result<String> {
        let mut body = serde_json::json!({
            "messages": messages,
            "stream": true,
            "temperature": 0.2,
        });
        if endpoint.built_in {
            // llama.cpp reports how much of the request it has read. Other servers may refuse the option.
            body["return_progress"] = true.into();
        } else {
            body["model"] = self.settings.model.as_str().into();
        }
        let resp = endpoint
            .auth(self.http.post(endpoint.url("chat/completions")).json(&body))
            .send()
            .await
            .with_context(|| endpoint.unreachable())?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            if endpoint.built_in && text.contains("exceed_context_size_error") {
                return Err(TooLong.into());
            }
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
                if let Some(read) = v.get("prompt_progress").and_then(progress) {
                    on_event(Event::Reading(read));
                }
                if let Some(t) = v.pointer("/choices/0/delta/content").and_then(|c| c.as_str()) {
                    full.push_str(t);
                    let visible = filter.push(t);
                    if !visible.is_empty() {
                        on_event(Event::Token(&visible));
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

impl BuiltIn {
    /// The engine with the model loaded, started if it isn't running.
    async fn endpoint(&self, on_event: &mut (impl FnMut(Event) + Send)) -> Result<Endpoint> {
        let mut session = self.session.lock().await;
        match session.as_ref().map(Session::ended) {
            Some(None) => {}
            Some(Some(Ended::Stopped)) => bail!(STOPPED),
            None | Some(Some(Ended::Crashed)) => {
                on_event(Event::Loading);
                *session = None;
                *session = Some(self.server.open(&self.launch).await?);
            }
        }
        let session = session.as_ref().context("the AI engine is not running")?;
        Ok(Endpoint { base_url: session.base_url(), key: Some(session.key().into()), built_in: true })
    }
}

impl Endpoint {
    fn url(&self, path: &str) -> String {
        format!("{}/{}", self.base_url.trim_end_matches('/'), path)
    }

    fn auth(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match &self.key {
            Some(k) => req.bearer_auth(k),
            None => req,
        }
    }

    fn unreachable(&self) -> String {
        if self.built_in {
            "the AI engine does not respond".into()
        } else {
            format!("cannot reach {}. Is Ollama (or your LLM server) running?", self.base_url)
        }
    }
}

/// Share of the request that llama.cpp has read, from its `prompt_progress` report.
fn progress(p: &serde_json::Value) -> Option<f32> {
    let total = p.get("total")?.as_f64().filter(|t| *t > 0.0)?;
    Some((p.get("processed")?.as_f64()? / total).clamp(0.0, 1.0) as f32)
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
## Decisions\nBullet list, or only the word None.\n\
## Action items\nChecklist lines like `- [ ] **Owner** — task (due date if mentioned)`, or only the word None \
without a checkbox.\n\
## Open questions\nBullet list, or only the word None.";

/// How far a summary or an answer is until its text arrives.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(tag = "stage", rename_all = "snake_case")]
pub enum Stage {
    /// The built-in AI is loading its model into memory.
    Loading,
    /// Reading the transcript, or part `part` (from 1) of `parts` of a long one. `progress` is the
    /// share read (0–1); only the built-in AI reports it.
    Reading { part: usize, parts: usize, progress: Option<f32> },
    /// Taking notes on that part.
    Noting { part: usize, parts: usize },
    /// Reading the notes on all parts to write the summary.
    Combining,
}

/// News about a summary or an answer being written.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Update<'a> {
    Stage(Stage),
    /// More of the text.
    Token(&'a str),
}

/// Summarise a meeting. Long transcripts are condensed chunk by chunk first (map-reduce).
pub async fn summarize(
    client: &LlmClient,
    title: &str,
    notes: &str,
    segments: &[Segment],
    mut on_update: impl FnMut(Update) + Send,
) -> Result<String> {
    let transcript = transcript_text(segments);
    if transcript.trim().is_empty() {
        bail!("the transcript is empty");
    }
    let mut budget = client.context_chars(SUMMARY_CHARS);
    loop {
        match summarize_within(client, title, notes, &transcript, budget, &mut on_update).await {
            Err(e) if e.is::<TooLong>() && budget > MIN_CHARS => budget /= 2,
            result => return result,
        }
    }
}

/// Summarise with requests of up to `budget` characters of transcript.
async fn summarize_within(
    client: &LlmClient,
    title: &str,
    notes: &str,
    transcript: &str,
    budget: usize,
    on_update: &mut (impl FnMut(Update) + Send),
) -> Result<String> {
    let mut chunks = chunk_lines(transcript, budget);
    let mut condensed = false;
    // The notes on the parts of a very long meeting can be too long as well: condense them again.
    while chunks.len() > 1 {
        let parts = chunks.len();
        let mut partials = vec![];
        for (i, c) in chunks.iter().enumerate() {
            let part = i + 1;
            on_update(Update::Stage(Stage::Reading { part, parts, progress: None }));
            let msgs = [
                Message::system(SUMMARY_SYSTEM),
                Message::user(format!(
                    "This is part {part} of {parts} of the meeting \"{title}\". Extract detailed notes: key points, \
                     decisions, action items (with owners and dates), open questions, and important numbers. \
                     Keep timestamps for important moments.\n\n{c}"
                )),
            ];
            let mut noting = false;
            let partial = client
                .chat(&msgs, |e| match e {
                    Event::Loading => on_update(Update::Stage(Stage::Loading)),
                    Event::Reading(p) => on_update(Update::Stage(Stage::Reading { part, parts, progress: Some(p) })),
                    Event::Token(_) if !noting => {
                        noting = true;
                        on_update(Update::Stage(Stage::Noting { part, parts }));
                    }
                    Event::Token(_) => {}
                })
                .await?;
            partials.push(partial);
        }
        let joined = partials.join("\n\n---\n\n");
        // Notes that didn't get shorter never will.
        let shorter = joined.len() < chunks.iter().map(String::len).sum();
        chunks = if shorter { chunk_lines(&joined, budget) } else { vec![joined] };
        condensed = true;
    }
    let material = if condensed {
        format!("Notes from consecutive parts of the meeting:\n\n{}", chunks.concat())
    } else {
        format!("Transcript:\n{}", chunks.concat())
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
    if condensed {
        on_update(Update::Stage(Stage::Combining));
    }
    client
        .chat(&msgs, |e| {
            on_update(match e {
                Event::Loading => Update::Stage(Stage::Loading),
                Event::Reading(_) if condensed => Update::Stage(Stage::Combining),
                Event::Reading(p) => Update::Stage(Stage::Reading { part: 1, parts: 1, progress: Some(p) }),
                Event::Token(t) => Update::Token(t),
            })
        })
        .await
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
    mut on_update: impl FnMut(Update) + Send,
) -> Result<String> {
    let mut budget = client.context_chars(ANSWER_CHARS);
    loop {
        let context = match meeting_id {
            Some(id) => meeting_context(db, id, question, budget)?,
            None => library_context(db, question, budget)?,
        };
        let mut msgs = vec![Message::system(format!(
            "You answer questions about the user's meetings using only the context below. Quote timestamps \
             like [12:34] when useful. If the answer is not in the context, say so.\n\n{context}"
        ))];
        msgs.extend(history.iter().cloned());
        msgs.push(Message::user(question));
        let result = client
            .chat(&msgs, |e| {
                on_update(match e {
                    Event::Loading => Update::Stage(Stage::Loading),
                    Event::Reading(p) => Update::Stage(Stage::Reading { part: 1, parts: 1, progress: Some(p) }),
                    Event::Token(t) => Update::Token(t),
                })
            })
            .await;
        match result {
            Err(e) if e.is::<TooLong>() && budget > MIN_CHARS => budget /= 2,
            result => return result,
        }
    }
}

/// What there is to know about a meeting: its summary, the user's notes and the transcript, or the
/// parts of it that fit the question if it has more than `budget` characters.
fn meeting_context(db: &Db, id: &str, question: &str, budget: usize) -> Result<String> {
    let m = db.meeting(id)?;
    let segs: Vec<Segment> = db.segments(id)?.into_iter().map(|s| s.segment).collect();
    let full = transcript_text(&segs);
    // Without the checkboxes, which would turn up in answers as "[ ]".
    let summary = db.summary(id)?.map(|s| s.markdown.replace("- [ ] ", "- ")).unwrap_or_default();
    let body = if full.len() <= budget {
        format!("Full transcript:\n{full}")
    } else {
        let mut left = budget;
        let mut lines: Vec<_> = db
            .relevant_segments(Some(id), question, 40)?
            .into_iter()
            .map(|(_, s)| s.segment)
            .take_while(|s| {
                let fits = s.text.len() <= left;
                left = left.saturating_sub(s.text.len());
                fits
            })
            .collect();
        lines.sort_by(|a, b| a.start.total_cmp(&b.start));
        format!("Most relevant transcript excerpts:\n{}", transcript_text(&lines))
    };
    Ok(format!(
        "Meeting: \"{}\" on {}.\n\nSummary:\n{summary}\n\nUser notes:\n{}\n\n{body}",
        m.title,
        m.created_at.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M"),
        m.notes
    ))
}

/// Passages from all meetings that fit the question.
fn library_context(db: &Db, question: &str, budget: usize) -> Result<String> {
    let mut out = String::from("Excerpts from the user's meetings:\n");
    for (mid, s) in db.relevant_segments(None, question, 60)? {
        let title =
            db.meeting(&mid).map(|m| format!("{} ({})", m.title, m.created_at.format("%Y-%m-%d"))).unwrap_or_default();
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
    Ok(out)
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

    /// Settings and data folder as after downloading an AI model, which is the file `gguf`.
    fn installed(gguf: &std::path::Path) -> (tempfile::TempDir, Paths, Settings) {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::at(dir.path()).unwrap();
        let model = paths.model_dir("gemma-4-e2b");
        std::fs::create_dir_all(&model).unwrap();
        std::fs::copy(gguf, model.join("model.gguf")).unwrap();
        std::fs::write(model.join(".complete"), b"ok").unwrap();
        (dir, paths, Settings::default())
    }

    fn said(speaker: &str, start: f32, text: &str) -> Segment {
        Segment { start, end: start + 2.0, text: text.into(), speaker: Some(speaker.into()), words: vec![] }
    }

    /// The built-in AI with a stand-in for llama-server: a script that starts like it and goes on
    /// with `then`, while `reply` answers the requests. `None` drops the connection. The engine is
    /// in the first of the folders.
    #[cfg(unix)]
    fn fake_engine(
        then: &str,
        mut reply: impl FnMut(&str) -> Option<String> + Send + 'static,
    ) -> ([tempfile::TempDir; 2], LlmClient) {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::os::unix::fs::PermissionsExt;

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for conn in listener.incoming().flatten() {
                let mut conn = BufReader::new(conn);
                let (mut line, mut length) = (String::new(), 0);
                while conn.read_line(&mut line).unwrap_or(0) > 2 {
                    if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                        length = n.trim().parse().unwrap();
                    }
                    line.clear();
                }
                let mut body = vec![0; length];
                conn.read_exact(&mut body).unwrap();
                if let Some(response) = reply(&String::from_utf8(body).unwrap()) {
                    conn.get_mut().write_all(response.as_bytes()).unwrap();
                }
            }
        });

        let engine = tempfile::tempdir().unwrap();
        let exe = engine.path().join("llama-server");
        let script = format!(
            "#!/bin/sh\n\
             echo \"$*\" >> {:?}\n\
             echo \"0.01 I srv  listening on http://127.0.0.1:{port}\" >&2\n\
             {then}\n",
            engine.path().join("starts"),
        );
        std::fs::write(&exe, script).unwrap();
        std::fs::set_permissions(&exe, PermissionsExt::from_mode(0o755)).unwrap();
        let (data, paths, settings) = installed(&exe);
        let server = LlmServer::at(engine.path().into(), std::time::Duration::from_secs(60));
        let client = LlmClient::from_settings(&settings, &paths, &server).unwrap();
        ([engine, data], client)
    }

    #[cfg(unix)]
    fn http(status: &str, body: String) -> Option<String> {
        Some(format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()))
    }

    #[cfg(unix)]
    fn http_reply(text: &str) -> Option<String> {
        let delta = serde_json::json!({ "choices": [{ "delta": { "content": text } }] });
        http("200 OK", format!("data: {delta}\n\ndata: [DONE]\n\n"))
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn continues_without_the_graphics_card_after_a_crash() {
        let mut asked = 0;
        let ([engine, _data], client) =
            fake_engine("case \"$*\" in *'--device none'*) exec cat ;; *) sleep 0.4; exit 134 ;; esac", move |_| {
                asked += 1;
                if asked == 1 {
                    std::thread::sleep(std::time::Duration::from_secs(1));
                    return None;
                }
                http_reply("Hello")
            });
        let mut events = vec![];
        let reply = client.chat(&[Message::user("Hi")], |e| events.push(format!("{e:?}"))).await.unwrap();
        assert_eq!(reply, "Hello");
        assert_eq!(events, ["Loading", "Loading", "Token(\"Hello\")"]);
        let starts = std::fs::read_to_string(engine.path().join("starts")).unwrap();
        let without_gpu: Vec<bool> = starts.lines().map(|l| l.contains("--device none")).collect();
        assert_eq!(without_gpu, [false, true]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn reads_in_smaller_parts_what_is_too_long_for_the_model() {
        let (_dirs, client) = fake_engine("exec cat", |request| {
            if request.len() > 6_000 {
                let error = serde_json::json!({ "error": { "code": 400, "type": "exceed_context_size_error" } });
                return http("400 Bad Request", error.to_string());
            }
            http_reply(if request.contains("Extract detailed notes") { "Noted." } else { "Summary." })
        });
        let remark = "We talked about the launch. ".repeat(5);
        let segments: Vec<_> = (0..100).map(|i| said("Ana", i as f32, &remark)).collect();
        let mut stages = vec![];
        let summary = summarize(&client, "Launch", "", &segments, |u| {
            if let Update::Stage(s) = u {
                stages.push(s);
            }
        });
        assert_eq!(summary.await.unwrap(), "Summary.");
        // 100 remarks of 150 characters, 4,000 at a time.
        assert!(stages.contains(&Stage::Noting { part: 4, parts: 4 }), "{stages:?}");
        assert_eq!(stages.last(), Some(&Stage::Combining));

        let db = Db::open_in_memory().unwrap();
        db.create_meeting("m", "Launch", false, None, None).unwrap();
        db.replace_segments("m", &segments).unwrap();
        let reply = answer(&client, &db, Some("m"), "What about the launch?", &[], |_| {}).await;
        assert_eq!(reply.unwrap(), "Summary.");
        let history = [Message::user("x".repeat(9_000))];
        let error = answer(&client, &db, Some("m"), "And the rest?", &history, |_| {}).await.unwrap_err();
        assert_eq!(error.to_string(), "the text is too long for the AI model");
    }

    #[tokio::test]
    async fn a_missing_ai_model_is_explained() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::at(dir.path()).unwrap();
        let mut settings = Settings::default();
        let server = LlmServer::new(dir.path());
        assert!(!has_model(&settings.llm, &paths));
        let error = LlmClient::from_settings(&settings, &paths, &server).err().unwrap().to_string();
        assert!(error.contains("no AI model is installed"), "{error}");
        settings.llm.provider = LlmProvider::Server;
        assert!(has_model(&settings.llm, &paths));
        assert_eq!(LlmClient::from_settings(&settings, &paths, &server).unwrap().model_name(), "llama3.2:3b");
    }

    /// See the tests of `llm_server` for how to run this one.
    #[tokio::test]
    #[ignore = "needs the engine and a model"]
    async fn real_engine_writes_summaries_and_answers() {
        let model = std::env::var_os("OPENMIND_TEST_MODEL").expect("OPENMIND_TEST_MODEL names a GGUF file");
        let (_dir, paths, settings) = installed(model.as_ref());
        let server = LlmServer::new("");
        let client = LlmClient::from_settings(&settings, &paths, &server).unwrap();
        assert_eq!(client.model_name(), "Gemma 4 E2B");
        let segments = [said("Ana", 0.0, "We ship on Tuesday."), said("Ben", 2.0, "I will write the notes.")];

        let (mut stages, mut text) = (vec![], String::new());
        let summary = summarize(&client, "Launch", "", &segments, |u| match u {
            Update::Stage(s) => stages.push(s),
            Update::Token(t) => text.push_str(t),
        })
        .await
        .unwrap();
        assert_eq!(summary, text.trim());
        assert_eq!(stages[0], Stage::Loading);
        assert_eq!(stages.last(), Some(&Stage::Reading { part: 1, parts: 1, progress: Some(1.0) }));

        let db = Db::open_in_memory().unwrap();
        db.create_meeting("m", "Launch", false, None, None).unwrap();
        db.replace_segments("m", &segments).unwrap();
        stages.clear();
        let answer = answer(&client, &db, Some("m"), "When do we ship?", &[], |u| {
            if let Update::Stage(s) = u {
                stages.push(s);
            }
        });
        assert!(!answer.await.unwrap().is_empty());
        assert!(!stages.contains(&Stage::Loading), "the model stays loaded between requests");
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
