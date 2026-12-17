import { useMemo, useState } from "react";
import type { AppContext, Route } from "../App";
import type { Meeting } from "../api";
import { cx, dayLabel, duration, timeLabel } from "../util";
import { Icon } from "./Icon";

export default function Sidebar({ ctx, route }: { ctx: AppContext; route: Route }) {
  const [query, setQuery] = useState(route.kind === "search" ? route.query : "");

  const groups = useMemo(() => {
    const out: { label: string; items: Meeting[] }[] = [];
    for (const m of ctx.meetings) {
      const label = dayLabel(m.created_at);
      const last = out[out.length - 1];
      if (last?.label === label) last.items.push(m);
      else out.push({ label, items: [m] });
    }
    return out;
  }, [ctx.meetings]);

  const activeId = route.kind === "meeting" || route.kind === "recording" ? route.id : null;

  return (
    <aside className="sidebar">
      <div className="brand" data-tauri-drag-region>
        <div className="logo-mark small" />
        <span>OpenMind</span>
      </div>

      {ctx.recordingId ? (
        <button
          className="record-btn recording"
          onClick={() => ctx.navigate({ kind: "recording", id: ctx.recordingId! })}
        >
          <span className="rec-dot" /> Recording…
        </button>
      ) : (
        <button className="record-btn" onClick={() => ctx.startRecording()}>
          <Icon name="mic" /> New recording
        </button>
      )}

      <form
        className="search-box"
        onSubmit={(e) => {
          e.preventDefault();
          if (query.trim()) ctx.navigate({ kind: "search", query: query.trim() });
        }}
      >
        <Icon name="search" />
        <input
          placeholder="Search transcripts"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          aria-label="Search transcripts"
        />
      </form>

      <nav className="nav">
        <button className={cx(route.kind === "home" && "active")} onClick={() => ctx.navigate({ kind: "home" })}>
          <Icon name="home" /> Home
        </button>
        <button className={cx(route.kind === "ask" && "active")} onClick={() => ctx.navigate({ kind: "ask" })}>
          <Icon name="sparkle" /> Ask your meetings
        </button>
        <button
          className={cx(route.kind === "settings" && "active")}
          onClick={() => ctx.navigate({ kind: "settings" })}
        >
          <Icon name="settings" /> Settings
        </button>
      </nav>

      <div className="meeting-list">
        {groups.length === 0 && <p className="empty-hint">Your meetings will appear here.</p>}
        {groups.map((g) => (
          <section key={g.label}>
            <h4>{g.label}</h4>
            {g.items.map((m) => (
              <button
                key={m.id}
                className={cx("meeting-item", activeId === m.id && "active")}
                onClick={() =>
                  ctx.navigate(
                    m.id === ctx.recordingId ? { kind: "recording", id: m.id } : { kind: "meeting", id: m.id },
                  )
                }
              >
                <span className="meeting-title">{m.title}</span>
                <span className="meeting-meta">
                  {timeLabel(m.created_at)}
                  {m.duration_sec > 0 && ` · ${duration(m.duration_sec)}`}
                  {m.status === "recording" && <span className="pill pill-rec">rec</span>}
                  {m.status === "processing" && <span className="pill">processing</span>}
                  {m.status === "error" && <span className="pill pill-err">error</span>}
                </span>
              </button>
            ))}
          </section>
        ))}
      </div>
    </aside>
  );
}
