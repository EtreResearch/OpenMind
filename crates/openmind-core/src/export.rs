//! Transcript export: Markdown, plain text, SRT, WebVTT, JSON and Word (.docx).

use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::Path;

use crate::storage::{Meeting, Summary};
use crate::Segment;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Md,
    Txt,
    Srt,
    Vtt,
    Json,
    Docx,
}

impl Format {
    pub fn extension(&self) -> &'static str {
        match self {
            Self::Md => "md",
            Self::Txt => "txt",
            Self::Srt => "srt",
            Self::Vtt => "vtt",
            Self::Json => "json",
            Self::Docx => "docx",
        }
    }
}

pub struct ExportInput<'a> {
    pub meeting: &'a Meeting,
    pub segments: &'a [Segment],
    pub summary: Option<&'a Summary>,
}

/// `hh:mm:ss` (or `mm:ss` under an hour).
pub fn clock(t: f32) -> String {
    let t = t.max(0.0) as u64;
    let (h, m, s) = (t / 3600, (t % 3600) / 60, t % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

fn subtitle_time(t: f32, sep: char) -> String {
    let ms = (t.max(0.0) * 1000.0).round() as u64;
    format!("{:02}:{:02}:{:02}{sep}{:03}", ms / 3_600_000, (ms / 60_000) % 60, (ms / 1000) % 60, ms % 1000)
}

fn speaker(s: &Segment) -> &str {
    s.speaker.as_deref().unwrap_or("Speaker")
}

pub fn to_markdown(i: &ExportInput) -> String {
    let m = i.meeting;
    let mut out = format!(
        "# {}\n\n*{} · {}*\n\n",
        m.title,
        m.created_at.with_timezone(&chrono::Local).format("%A %e %B %Y, %H:%M"),
        clock(m.duration_sec)
    );
    if let Some(s) = i.summary {
        out.push_str(s.markdown.trim());
        out.push_str("\n\n---\n\n");
    }
    if !m.notes.trim().is_empty() {
        out.push_str("## Notes\n\n");
        out.push_str(m.notes.trim());
        out.push_str("\n\n");
    }
    out.push_str("## Transcript\n\n");
    for s in i.segments {
        out.push_str(&format!("**{}** [{}]: {}\n\n", speaker(s), clock(s.start), s.text));
    }
    out
}

pub fn to_text(i: &ExportInput) -> String {
    let mut out = format!(
        "{}\n{}\n\n",
        i.meeting.title,
        i.meeting.created_at.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M")
    );
    for s in i.segments {
        out.push_str(&format!("[{}] {}: {}\n", clock(s.start), speaker(s), s.text));
    }
    out
}

pub fn to_srt(segments: &[Segment]) -> String {
    let mut out = String::new();
    for (n, s) in segments.iter().enumerate() {
        out.push_str(&format!(
            "{}\n{} --> {}\n{}: {}\n\n",
            n + 1,
            subtitle_time(s.start, ','),
            subtitle_time(s.end, ','),
            speaker(s),
            s.text
        ));
    }
    out
}

pub fn to_vtt(segments: &[Segment]) -> String {
    let mut out = String::from("WEBVTT\n\n");
    for s in segments {
        out.push_str(&format!(
            "{} --> {}\n<v {}>{}\n\n",
            subtitle_time(s.start, '.'),
            subtitle_time(s.end, '.'),
            speaker(s),
            s.text
        ));
    }
    out
}

pub fn to_json(i: &ExportInput) -> Result<String> {
    Ok(serde_json::to_string_pretty(&serde_json::json!({
        "meeting": i.meeting,
        "summary": i.summary.map(|s| &s.markdown),
        "segments": i.segments,
    }))?)
}

pub fn to_docx(i: &ExportInput) -> Result<Vec<u8>> {
    use docx_rs::*;
    let m = i.meeting;
    let mut doc = Docx::new()
        .add_paragraph(Paragraph::new().add_run(Run::new().add_text(&m.title).bold().size(40)))
        .add_paragraph(
            Paragraph::new().add_run(
                Run::new()
                    .add_text(format!(
                        "{} · {}",
                        m.created_at.with_timezone(&chrono::Local).format("%A %e %B %Y, %H:%M"),
                        clock(m.duration_sec)
                    ))
                    .italic()
                    .color("666666"),
            ),
        );
    if let Some(s) = i.summary {
        for line in s.markdown.lines() {
            let t = line.trim();
            if t.is_empty() {
                continue;
            }
            let p = if let Some(h) = t.strip_prefix("#").map(|h| h.trim_start_matches('#').trim()) {
                Paragraph::new().add_run(Run::new().add_text(h).bold().size(28))
            } else {
                Paragraph::new().add_run(Run::new().add_text(t.replace("**", "")))
            };
            doc = doc.add_paragraph(p);
        }
    }
    doc = doc.add_paragraph(Paragraph::new().add_run(Run::new().add_text("Transcript").bold().size(28)));
    for s in i.segments {
        doc = doc.add_paragraph(
            Paragraph::new()
                .add_run(Run::new().add_text(format!("{} ", speaker(s))).bold())
                .add_run(Run::new().add_text(format!("[{}] ", clock(s.start))).color("888888"))
                .add_run(Run::new().add_text(&s.text)),
        );
    }
    let mut buf = std::io::Cursor::new(Vec::new());
    doc.build().pack(&mut buf)?;
    Ok(buf.into_inner())
}

pub fn write(i: &ExportInput, format: Format, path: &Path) -> Result<()> {
    let bytes = match format {
        Format::Md => to_markdown(i).into_bytes(),
        Format::Txt => to_text(i).into_bytes(),
        Format::Srt => to_srt(i.segments).into_bytes(),
        Format::Vtt => to_vtt(i.segments).into_bytes(),
        Format::Json => to_json(i)?.into_bytes(),
        Format::Docx => to_docx(i)?,
    };
    std::fs::write(path, bytes)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MeetingStatus;

    fn input() -> (Meeting, Vec<Segment>) {
        let m = Meeting {
            id: "1".into(),
            title: "Standup".into(),
            title_auto: false,
            created_at: chrono::Utc::now(),
            duration_sec: 3725.0,
            status: MeetingStatus::Ready,
            audio_path: None,
            language: None,
            model: None,
            error: None,
            notes: String::new(),
            transcript_kind: None,
            has_summary: false,
        };
        let segs = vec![Segment {
            start: 1.5,
            end: 3.25,
            text: "Hello team.".into(),
            speaker: Some("You".into()),
            words: vec![],
        }];
        (m, segs)
    }

    #[test]
    fn formats() {
        let (m, segs) = input();
        let i = ExportInput { meeting: &m, segments: &segs, summary: None };
        assert_eq!(clock(3725.0), "1:02:05");
        assert_eq!(clock(65.0), "01:05");
        assert!(to_srt(&segs).contains("00:00:01,500 --> 00:00:03,250\nYou: Hello team."));
        assert!(to_vtt(&segs).starts_with("WEBVTT"));
        assert!(to_markdown(&i).contains("**You** [00:01]: Hello team."));
        let docx = to_docx(&i).unwrap();
        assert_eq!(&docx[..2], b"PK");
        assert!(to_json(&i).unwrap().contains("Hello team."));
    }
}
