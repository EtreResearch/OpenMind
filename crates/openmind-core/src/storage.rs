//! Local SQLite storage with FTS5 full-text search over every transcript.

use anyhow::{anyhow, Result};
use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::Arc;

use crate::{MeetingStatus, Segment, Word};

#[derive(Clone)]
pub struct Db {
    conn: Arc<Mutex<Connection>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Meeting {
    pub id: String,
    pub title: String,
    /// The title is the default one ("Meeting Dec 17, 2:49 PM"), which the AI summary may replace
    /// with a descriptive one. Renaming the meeting clears it.
    pub title_auto: bool,
    pub created_at: DateTime<Utc>,
    pub duration_sec: f32,
    pub status: MeetingStatus,
    pub audio_path: Option<String>,
    pub language: Option<String>,
    pub model: Option<String>,
    pub error: Option<String>,
    pub notes: String,
    /// How the transcript was produced: "live" or "final".
    pub transcript_kind: Option<String>,
    pub has_summary: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredSegment {
    pub id: i64,
    #[serde(flatten)]
    pub segment: Segment,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchHit {
    pub meeting_id: String,
    pub meeting_title: String,
    pub created_at: DateTime<Utc>,
    pub segment_id: Option<i64>,
    pub start: Option<f32>,
    pub speaker: Option<String>,
    /// Snippet with matches wrapped in `[[` `]]`.
    pub snippet: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Summary {
    pub meeting_id: String,
    pub markdown: String,
    pub model: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub id: i64,
    pub meeting_id: Option<String>,
    pub role: String,
    pub content: String,
    pub created_at: DateTime<Utc>,
}

const SCHEMA: &str = r#"
PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS meetings (
    id              TEXT PRIMARY KEY,
    title           TEXT NOT NULL,
    created_at      TEXT NOT NULL,
    duration_sec    REAL NOT NULL DEFAULT 0,
    status          TEXT NOT NULL,
    audio_path      TEXT,
    language        TEXT,
    model           TEXT,
    error           TEXT,
    notes           TEXT NOT NULL DEFAULT '',
    transcript_kind TEXT,
    title_auto      INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS segments (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    meeting_id  TEXT NOT NULL REFERENCES meetings(id) ON DELETE CASCADE,
    start       REAL NOT NULL,
    end         REAL NOT NULL,
    speaker     TEXT,
    text        TEXT NOT NULL,
    words       TEXT NOT NULL DEFAULT '[]'
);
CREATE INDEX IF NOT EXISTS segments_meeting ON segments(meeting_id, start);

CREATE VIRTUAL TABLE IF NOT EXISTS segments_fts USING fts5(
    text, content='segments', content_rowid='id', tokenize='porter unicode61'
);
CREATE TRIGGER IF NOT EXISTS segments_ai AFTER INSERT ON segments BEGIN
    INSERT INTO segments_fts(rowid, text) VALUES (new.id, new.text);
END;
CREATE TRIGGER IF NOT EXISTS segments_ad AFTER DELETE ON segments BEGIN
    INSERT INTO segments_fts(segments_fts, rowid, text) VALUES ('delete', old.id, old.text);
END;
CREATE TRIGGER IF NOT EXISTS segments_au AFTER UPDATE OF text ON segments BEGIN
    INSERT INTO segments_fts(segments_fts, rowid, text) VALUES ('delete', old.id, old.text);
    INSERT INTO segments_fts(rowid, text) VALUES (new.id, new.text);
END;

CREATE TABLE IF NOT EXISTS summaries (
    meeting_id  TEXT PRIMARY KEY REFERENCES meetings(id) ON DELETE CASCADE,
    markdown    TEXT NOT NULL,
    model       TEXT NOT NULL,
    created_at  TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS chat_messages (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    meeting_id  TEXT REFERENCES meetings(id) ON DELETE CASCADE,
    role        TEXT NOT NULL,
    content     TEXT NOT NULL,
    created_at  TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS chat_meeting ON chat_messages(meeting_id, id);
"#;

const MEETING_COLS: &str = "m.id, m.title, m.created_at, m.duration_sec, m.status, m.audio_path, m.language, m.model, \
     m.error, m.notes, m.transcript_kind, EXISTS(SELECT 1 FROM summaries s WHERE s.meeting_id = m.id), m.title_auto";

fn meeting_from_row(r: &Row) -> rusqlite::Result<Meeting> {
    Ok(Meeting {
        id: r.get(0)?,
        title: r.get(1)?,
        created_at: r.get(2)?,
        duration_sec: r.get(3)?,
        status: MeetingStatus::parse(&r.get::<_, String>(4)?),
        audio_path: r.get(5)?,
        language: r.get(6)?,
        model: r.get(7)?,
        error: r.get(8)?,
        notes: r.get(9)?,
        transcript_kind: r.get(10)?,
        has_summary: r.get(11)?,
        title_auto: r.get(12)?,
    })
}

/// Turn free text into a safe FTS5 prefix query: every term quoted, all terms required.
pub fn fts_query(input: &str) -> Option<String> {
    let terms = fts_terms(input);
    (!terms.is_empty()).then(|| terms.join(" "))
}

/// Like [`fts_query`] but any term may match (for ranking relevant context).
pub fn fts_query_any(input: &str) -> Option<String> {
    let terms = fts_terms(input);
    (!terms.is_empty()).then(|| terms.join(" OR "))
}

fn fts_terms(input: &str) -> Vec<String> {
    input
        .split_whitespace()
        .map(|t| t.chars().filter(|c| c.is_alphanumeric() || *c == '\'' || *c == '-').collect::<String>())
        .filter(|t| !t.is_empty())
        .map(|t| format!("\"{}\"*", t.replace('"', "")))
        .collect()
}

/// Bring databases created by older versions up to the current schema.
fn migrate(conn: &Connection) -> Result<()> {
    let has_column = |table: &str, column: &str| -> rusqlite::Result<bool> {
        conn.prepare("SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2")?.exists(params![table, column])
    };
    if !has_column("meetings", "title_auto")? {
        conn.execute_batch(
            "ALTER TABLE meetings ADD COLUMN title_auto INTEGER NOT NULL DEFAULT 0;
             -- Recordings that still carry the default name, e.g. \"Meeting Dec 17, 2:49 PM\".
             UPDATE meetings SET title_auto = 1
              WHERE title GLOB 'Meeting [A-Z][a-z][a-z] [0-9]*, [0-9]*:[0-9][0-9] [AP]M';",
        )?;
    }
    Ok(())
}

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        Self::init(Connection::open(path)?)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self> {
        conn.execute_batch(SCHEMA)?;
        migrate(&conn)?;
        Ok(Self { conn: Arc::new(Mutex::new(conn)) })
    }

    // ---- meetings -------------------------------------------------------------------------

    /// `title_auto`: the title is a default the AI summary may replace (see [`Db::set_auto_title`]).
    pub fn create_meeting(
        &self,
        id: &str,
        title: &str,
        title_auto: bool,
        audio_path: Option<&str>,
        model: Option<&str>,
    ) -> Result<Meeting> {
        self.conn.lock().execute(
            "INSERT INTO meetings (id, title, title_auto, created_at, status, audio_path, model)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![id, title, title_auto, Utc::now(), MeetingStatus::Recording.as_str(), audio_path, model],
        )?;
        self.meeting(id)
    }

    pub fn meeting(&self, id: &str) -> Result<Meeting> {
        self.conn
            .lock()
            .query_row(&format!("SELECT {MEETING_COLS} FROM meetings m WHERE m.id = ?1"), [id], meeting_from_row)
            .optional()?
            .ok_or_else(|| anyhow!("meeting {id} not found"))
    }

    pub fn list_meetings(&self, limit: u32, offset: u32) -> Result<Vec<Meeting>> {
        let c = self.conn.lock();
        let mut st =
            c.prepare(&format!("SELECT {MEETING_COLS} FROM meetings m ORDER BY m.created_at DESC LIMIT ?1 OFFSET ?2"))?;
        let rows = st.query_map(params![limit, offset], meeting_from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn set_status(&self, id: &str, status: MeetingStatus, error: Option<&str>) -> Result<()> {
        self.conn.lock().execute(
            "UPDATE meetings SET status = ?2, error = ?3 WHERE id = ?1",
            params![id, status.as_str(), error],
        )?;
        Ok(())
    }

    pub fn set_duration(&self, id: &str, duration_sec: f32) -> Result<()> {
        self.conn.lock().execute("UPDATE meetings SET duration_sec = ?2 WHERE id = ?1", params![id, duration_sec])?;
        Ok(())
    }

    /// Rename a meeting. The name is the user's from now on: the AI summary leaves it alone.
    pub fn set_title(&self, id: &str, title: &str) -> Result<()> {
        let title = title.trim();
        if title.is_empty() {
            return Err(anyhow!("the name cannot be empty"));
        }
        let n = self
            .conn
            .lock()
            .execute("UPDATE meetings SET title = ?2, title_auto = 0 WHERE id = ?1", params![id, title])?;
        if n == 0 {
            return Err(anyhow!("meeting {id} not found"));
        }
        Ok(())
    }

    /// Replace a default title with a generated one, unless the user renamed the meeting
    /// meanwhile. Returns whether the title changed. The new title is kept from then on.
    pub fn set_auto_title(&self, id: &str, title: &str) -> Result<bool> {
        let n = self.conn.lock().execute(
            "UPDATE meetings SET title = ?2, title_auto = 0 WHERE id = ?1 AND title_auto = 1",
            params![id, title.trim()],
        )?;
        Ok(n > 0)
    }

    pub fn set_notes(&self, id: &str, notes: &str) -> Result<()> {
        self.conn.lock().execute("UPDATE meetings SET notes = ?2 WHERE id = ?1", params![id, notes])?;
        Ok(())
    }

    pub fn set_transcript_info(&self, id: &str, kind: &str, model: &str, language: Option<&str>) -> Result<()> {
        self.conn.lock().execute(
            "UPDATE meetings SET transcript_kind = ?2, model = ?3, language = COALESCE(?4, language) WHERE id = ?1",
            params![id, kind, model, language],
        )?;
        Ok(())
    }

    /// The meeting's audio was deleted: forget its path.
    pub fn clear_audio_path(&self, id: &str) -> Result<()> {
        self.conn.lock().execute("UPDATE meetings SET audio_path = NULL WHERE id = ?1", [id])?;
        Ok(())
    }

    /// Finished meetings that still have audio on disk (candidates for freeing space).
    /// A meeting whose final pass failed is `ready` with its live transcript and an
    /// error; it keeps its audio so the final pass can be retried.
    pub fn ready_meetings_with_audio(&self) -> Result<Vec<Meeting>> {
        let c = self.conn.lock();
        let mut st = c.prepare(&format!(
            "SELECT {MEETING_COLS} FROM meetings m
             WHERE m.status = 'ready' AND m.error IS NULL AND m.audio_path IS NOT NULL"
        ))?;
        let rows = st.query_map([], meeting_from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn delete_meeting(&self, id: &str) -> Result<()> {
        self.conn.lock().execute("DELETE FROM meetings WHERE id = ?1", [id])?;
        Ok(())
    }

    /// Meetings left in `recording`/`processing` by a crash.
    pub fn interrupted_meetings(&self) -> Result<Vec<Meeting>> {
        let c = self.conn.lock();
        let mut st =
            c.prepare(&format!("SELECT {MEETING_COLS} FROM meetings m WHERE m.status IN ('recording', 'processing')"))?;
        let rows = st.query_map([], meeting_from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    // ---- transcript -----------------------------------------------------------------------

    pub fn append_segment(&self, meeting_id: &str, s: &Segment) -> Result<i64> {
        let c = self.conn.lock();
        c.execute(
            "INSERT INTO segments (meeting_id, start, end, speaker, text, words) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![meeting_id, s.start, s.end, s.speaker, s.text, serde_json::to_string(&s.words)?],
        )?;
        Ok(c.last_insert_rowid())
    }

    /// Atomically replace a meeting's transcript (used when the final pass completes).
    pub fn replace_segments(&self, meeting_id: &str, segs: &[Segment]) -> Result<()> {
        let mut c = self.conn.lock();
        let tx = c.transaction()?;
        tx.execute("DELETE FROM segments WHERE meeting_id = ?1", [meeting_id])?;
        {
            let mut st = tx.prepare(
                "INSERT INTO segments (meeting_id, start, end, speaker, text, words) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?;
            for s in segs {
                st.execute(params![meeting_id, s.start, s.end, s.speaker, s.text, serde_json::to_string(&s.words)?])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn segments(&self, meeting_id: &str) -> Result<Vec<StoredSegment>> {
        let c = self.conn.lock();
        let mut st = c.prepare(
            "SELECT id, start, end, speaker, text, words FROM segments WHERE meeting_id = ?1 ORDER BY start, id",
        )?;
        let rows = st.query_map([meeting_id], |r| {
            let words: String = r.get(5)?;
            Ok(StoredSegment {
                id: r.get(0)?,
                segment: Segment {
                    start: r.get(1)?,
                    end: r.get(2)?,
                    speaker: r.get(3)?,
                    text: r.get(4)?,
                    words: serde_json::from_str::<Vec<Word>>(&words).unwrap_or_default(),
                },
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn segment_meeting_id(&self, segment_id: i64) -> Result<String> {
        Ok(self.conn.lock().query_row("SELECT meeting_id FROM segments WHERE id = ?1", [segment_id], |r| r.get(0))?)
    }

    pub fn update_segment_text(&self, segment_id: i64, text: &str) -> Result<()> {
        // Word timings no longer match edited text.
        self.conn
            .lock()
            .execute("UPDATE segments SET text = ?2, words = '[]' WHERE id = ?1", params![segment_id, text])?;
        Ok(())
    }

    pub fn rename_speaker(&self, meeting_id: &str, from: &str, to: &str) -> Result<usize> {
        Ok(self.conn.lock().execute(
            "UPDATE segments SET speaker = ?3 WHERE meeting_id = ?1 AND speaker = ?2",
            params![meeting_id, from, to],
        )?)
    }

    pub fn set_segment_speaker(&self, segment_id: i64, speaker: &str) -> Result<()> {
        self.conn.lock().execute("UPDATE segments SET speaker = ?2 WHERE id = ?1", params![segment_id, speaker])?;
        Ok(())
    }

    // ---- search ---------------------------------------------------------------------------

    pub fn search(&self, query: &str, limit: u32) -> Result<Vec<SearchHit>> {
        let Some(q) = fts_query(query) else { return Ok(vec![]) };
        let c = self.conn.lock();
        let mut hits = vec![];
        // Title matches first.
        {
            let like = format!("%{}%", query.trim());
            let mut st = c.prepare(
                "SELECT id, title, created_at FROM meetings WHERE title LIKE ?1 ORDER BY created_at DESC LIMIT 20",
            )?;
            for r in st.query_map([like], |r| {
                Ok(SearchHit {
                    meeting_id: r.get(0)?,
                    meeting_title: r.get(1)?,
                    created_at: r.get(2)?,
                    segment_id: None,
                    start: None,
                    speaker: None,
                    snippet: String::new(),
                })
            })? {
                hits.push(r?);
            }
        }
        let mut st = c.prepare(
            "SELECT m.id, m.title, m.created_at, s.id, s.start, s.speaker,
                    snippet(segments_fts, 0, '[[', ']]', '…', 24)
             FROM segments_fts
             JOIN segments s ON s.id = segments_fts.rowid
             JOIN meetings m ON m.id = s.meeting_id
             WHERE segments_fts MATCH ?1
             ORDER BY bm25(segments_fts), m.created_at DESC
             LIMIT ?2",
        )?;
        let mut run = |q: &str| -> Result<Vec<SearchHit>> {
            st.query_map(params![q, limit], |r| {
                Ok(SearchHit {
                    meeting_id: r.get(0)?,
                    meeting_title: r.get(1)?,
                    created_at: r.get(2)?,
                    segment_id: r.get(3)?,
                    start: r.get(4)?,
                    speaker: r.get(5)?,
                    snippet: r.get(6)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
        };
        let mut found = run(&q)?;
        // No paragraph has every word: fall back to paragraphs with any of them, best first.
        if found.is_empty() {
            if let Some(any) = fts_query_any(query).filter(|a| *a != q) {
                found = run(&any)?;
            }
        }
        hits.extend(found);
        Ok(hits)
    }

    /// Best-matching segments within one meeting (or all meetings), for chat context.
    pub fn relevant_segments(
        &self,
        meeting_id: Option<&str>,
        query: &str,
        limit: u32,
    ) -> Result<Vec<(String, StoredSegment)>> {
        let Some(q) = fts_query_any(query) else { return Ok(vec![]) };
        let c = self.conn.lock();
        let mut st = c.prepare(
            "SELECT s.meeting_id, s.id, s.start, s.end, s.speaker, s.text
             FROM segments_fts JOIN segments s ON s.id = segments_fts.rowid
             WHERE segments_fts MATCH ?1 AND (?2 IS NULL OR s.meeting_id = ?2)
             ORDER BY bm25(segments_fts) LIMIT ?3",
        )?;
        let rows = st.query_map(params![q, meeting_id, limit], |r| {
            Ok((
                r.get::<_, String>(0)?,
                StoredSegment {
                    id: r.get(1)?,
                    segment: Segment {
                        start: r.get(2)?,
                        end: r.get(3)?,
                        speaker: r.get(4)?,
                        text: r.get(5)?,
                        words: vec![],
                    },
                },
            ))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    // ---- summaries & chat -----------------------------------------------------------------

    pub fn save_summary(&self, meeting_id: &str, markdown: &str, model: &str) -> Result<()> {
        self.conn.lock().execute(
            "INSERT INTO summaries (meeting_id, markdown, model, created_at) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(meeting_id) DO UPDATE SET markdown = excluded.markdown, model = excluded.model,
             created_at = excluded.created_at",
            params![meeting_id, markdown, model, Utc::now()],
        )?;
        Ok(())
    }

    /// Whether any meeting has a summary.
    pub fn has_summaries(&self) -> Result<bool> {
        Ok(self.conn.lock().query_row("SELECT EXISTS(SELECT 1 FROM summaries)", [], |r| r.get(0))?)
    }

    pub fn summary(&self, meeting_id: &str) -> Result<Option<Summary>> {
        Ok(self
            .conn
            .lock()
            .query_row(
                "SELECT meeting_id, markdown, model, created_at FROM summaries WHERE meeting_id = ?1",
                [meeting_id],
                |r| Ok(Summary { meeting_id: r.get(0)?, markdown: r.get(1)?, model: r.get(2)?, created_at: r.get(3)? }),
            )
            .optional()?)
    }

    pub fn add_chat_message(&self, meeting_id: Option<&str>, role: &str, content: &str) -> Result<ChatMessage> {
        let c = self.conn.lock();
        let now = Utc::now();
        c.execute(
            "INSERT INTO chat_messages (meeting_id, role, content, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![meeting_id, role, content, now],
        )?;
        Ok(ChatMessage {
            id: c.last_insert_rowid(),
            meeting_id: meeting_id.map(String::from),
            role: role.into(),
            content: content.into(),
            created_at: now,
        })
    }

    pub fn chat_messages(&self, meeting_id: Option<&str>) -> Result<Vec<ChatMessage>> {
        let c = self.conn.lock();
        let mut st = c.prepare(
            "SELECT id, meeting_id, role, content, created_at FROM chat_messages
             WHERE meeting_id IS ?1 ORDER BY id",
        )?;
        let rows = st.query_map([meeting_id], |r| {
            Ok(ChatMessage {
                id: r.get(0)?,
                meeting_id: r.get(1)?,
                role: r.get(2)?,
                content: r.get(3)?,
                created_at: r.get(4)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn clear_chat(&self, meeting_id: Option<&str>) -> Result<()> {
        self.conn.lock().execute("DELETE FROM chat_messages WHERE meeting_id IS ?1", [meeting_id])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(t: &str, s: f32, spk: &str) -> Segment {
        Segment { start: s, end: s + 1.0, text: t.into(), speaker: Some(spk.into()), words: vec![] }
    }

    #[test]
    fn meeting_lifecycle_search_and_cascade() {
        let db = Db::open_in_memory().unwrap();
        let m = db.create_meeting("m1", "Quarterly planning", false, Some("/x/mix.wav"), None).unwrap();
        assert_eq!(m.status, MeetingStatus::Recording);
        db.append_segment("m1", &seg("We should ship the roadmap in March", 0.0, "S1")).unwrap();
        db.replace_segments(
            "m1",
            &[seg("Budget review for marketing", 0.0, "S1"), seg("Hiring two engineers", 2.0, "S2")],
        )
        .unwrap();
        assert_eq!(db.segments("m1").unwrap().len(), 2);

        let hits = db.search("engin", 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert!(hits[0].snippet.contains("[[engineers]]"), "{}", hits[0].snippet);
        assert!(db.search("roadmap", 10).unwrap().is_empty(), "replaced text must leave the index");
        assert_eq!(db.search("quarterly", 10).unwrap().len(), 1, "title match");
        assert_eq!(db.search("budget engineers", 10).unwrap().len(), 2, "any-word fallback");
        assert_eq!(db.search("budget marketing", 10).unwrap().len(), 1, "all words in one paragraph");

        let id = db.segments("m1").unwrap()[1].id;
        db.update_segment_text(id, "Hiring three engineers").unwrap();
        assert_eq!(db.search("three", 10).unwrap().len(), 1);

        assert_eq!(db.rename_speaker("m1", "S2", "Dana").unwrap(), 1);
        db.save_summary("m1", "# Summary", "llama").unwrap();
        db.save_summary("m1", "# Summary v2", "llama").unwrap();
        assert_eq!(db.summary("m1").unwrap().unwrap().markdown, "# Summary v2");
        assert!(db.meeting("m1").unwrap().has_summary);

        db.add_chat_message(Some("m1"), "user", "hi").unwrap();
        db.add_chat_message(None, "user", "global").unwrap();
        assert_eq!(db.chat_messages(Some("m1")).unwrap().len(), 1);
        assert_eq!(db.chat_messages(None).unwrap().len(), 1);

        let rel = db.relevant_segments(Some("m1"), "budget hiring", 5).unwrap();
        assert_eq!(rel.len(), 2);

        db.delete_meeting("m1").unwrap();
        assert!(db.segments("m1").unwrap().is_empty());
        assert!(db.search("engineers", 10).unwrap().is_empty());
    }

    #[test]
    fn only_finished_meetings_offer_their_audio_for_deletion() {
        let db = Db::open_in_memory().unwrap();
        db.create_meeting("done", "Done", false, Some("/x/done/mix.wav"), None).unwrap();
        db.set_status("done", MeetingStatus::Ready, None).unwrap();
        db.create_meeting("busy", "Busy", false, Some("/x/busy/mix.wav"), None).unwrap();
        db.set_status("busy", MeetingStatus::Processing, None).unwrap();
        db.create_meeting("failed", "Failed", false, Some("/x/failed/mix.wav"), None).unwrap();
        db.set_status("failed", MeetingStatus::Error, Some("boom")).unwrap();
        // Final pass failed but the live transcript was kept: ready, with the error.
        db.create_meeting("live", "Live only", false, Some("/x/live/mix.wav"), None).unwrap();
        db.set_status("live", MeetingStatus::Ready, Some("final pass failed")).unwrap();

        let ids: Vec<String> = db.ready_meetings_with_audio().unwrap().into_iter().map(|m| m.id).collect();
        assert_eq!(ids, ["done"]); // processing and failed meetings still need their audio

        db.clear_audio_path("done").unwrap();
        assert!(db.meeting("done").unwrap().audio_path.is_none());
        assert!(db.ready_meetings_with_audio().unwrap().is_empty());
    }

    #[test]
    fn renaming_keeps_the_name_and_ai_titles_only_replace_defaults() {
        let db = Db::open_in_memory().unwrap();
        db.create_meeting("auto", "Meeting Dec 17, 2:49 PM", true, None, None).unwrap();
        db.create_meeting("named", "Design review", false, None, None).unwrap();
        assert!(db.meeting("auto").unwrap().title_auto);

        // A generated title replaces only a default one, once.
        assert!(!db.set_auto_title("named", "Something else").unwrap());
        assert_eq!(db.meeting("named").unwrap().title, "Design review");
        assert!(db.set_auto_title("auto", "Roadmap planning").unwrap());
        let m = db.meeting("auto").unwrap();
        assert_eq!((m.title.as_str(), m.title_auto), ("Roadmap planning", false));
        assert!(!db.set_auto_title("auto", "Another title").unwrap());

        // The user's name wins over a later generated one.
        db.create_meeting("renamed", "Meeting Dec 18, 9:00 AM", true, None, None).unwrap();
        db.set_title("renamed", "  Standup  ").unwrap();
        assert!(!db.set_auto_title("renamed", "Daily sync").unwrap());
        assert_eq!(db.meeting("renamed").unwrap().title, "Standup");

        assert!(db.set_title("renamed", "   ").is_err(), "empty names are refused");
        assert!(db.set_title("missing", "Name").is_err());
        assert_eq!(db.search("standup", 10).unwrap().len(), 1, "search finds the new name");
    }

    #[test]
    fn old_databases_gain_the_title_flag() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old.db");
        {
            // The meetings table as version 0.1.0 created it.
            let c = Connection::open(&path).unwrap();
            c.execute_batch(
                "CREATE TABLE meetings (id TEXT PRIMARY KEY, title TEXT NOT NULL, created_at TEXT NOT NULL,
                 duration_sec REAL NOT NULL DEFAULT 0, status TEXT NOT NULL, audio_path TEXT, language TEXT,
                 model TEXT, error TEXT, notes TEXT NOT NULL DEFAULT '', transcript_kind TEXT);
                 INSERT INTO meetings (id, title, created_at, status) VALUES
                   ('a', 'Meeting Dec 17, 2:49 PM', '2026-12-17T14:49:00Z', 'ready'),
                   ('b', 'Meeting Jan 3, 10:05 AM', '2027-01-03T10:05:00Z', 'ready'),
                   ('c', 'Meeting with Dana', '2026-12-18T09:00:00Z', 'ready');",
            )
            .unwrap();
        }
        let db = Db::open(&path).unwrap();
        let auto = |id: &str| db.meeting(id).unwrap().title_auto;
        assert!(auto("a") && auto("b"));
        assert!(!auto("c"), "a name the user chose is not a default");
        drop(db);
        assert!(Db::open(&path).unwrap().meeting("a").unwrap().title_auto, "migrating twice is harmless");
    }

    #[test]
    fn fts_query_is_sanitised() {
        assert_eq!(fts_query("hello  \"world\" OR"), Some("\"hello\"* \"world\"* \"OR\"*".into()));
        assert_eq!(fts_query(" ()* "), None);
    }
}
