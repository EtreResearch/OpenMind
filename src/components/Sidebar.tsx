import { useMemo, useRef, useState } from "react";
import { ask } from "@tauri-apps/plugin-dialog";
import type { AppContext, Route } from "../App";
import { api, errorText, type Meeting } from "../api";
import { clock, cx, dayLabel, duration, timeLabel, useEvent } from "../util";
import { Icon, Mark } from "./Icon";
import { MenuButton } from "./Menu";
import { RenameInput } from "./Rename";
import { INSTALLING_HINT, UpdateCard, type Updates } from "./Updates";

export default function Sidebar({ ctx, route, updates }: { ctx: AppContext; route: Route; updates: Updates }) {
  const [query, setQuery] = useState(route.kind === "search" ? route.query : "");
  const [renaming, setRenaming] = useState<string | null>(null);
  const searchInput = useRef<HTMLInputElement>(null);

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
  const open = (m: Meeting) =>
    ctx.navigate(m.id === ctx.recordingId ? { kind: "recording", id: m.id } : { kind: "meeting", id: m.id });

  const rename = async (m: Meeting, title: string | null) => {
    setRenaming(null);
    if (!title) return;
    try {
      await api.renameMeeting(m.id, title);
      await ctx.reloadMeetings();
    } catch (e) {
      ctx.toast(errorText(e), "error");
    }
  };

  const remove = async (m: Meeting) => {
    const ok = await ask(`Delete “${m.title}” and its transcript? This can’t be undone.`, {
      title: "Delete meeting",
      kind: "warning",
      okLabel: "Delete",
    });
    if (!ok) return;
    try {
      await api.deleteMeeting(m.id);
      if (activeId === m.id) ctx.navigate({ kind: "home" });
      await ctx.reloadMeetings();
    } catch (e) {
      ctx.toast(errorText(e), "error");
    }
  };

  const nav = (kind: "home" | "ask" | "settings", label: string, icon: string) => (
    <button
      className={cx("nav-item", route.kind === kind && "active")}
      aria-current={route.kind === kind ? "page" : undefined}
      onClick={() => ctx.navigate({ kind })}
    >
      <Icon name={icon} /> {label}
    </button>
  );

  return (
    <aside className="sidebar">
      <div className="brand" data-tauri-drag-region>
        <Mark />
        <span>OpenMind</span>
      </div>

      <div className="sidebar-top">
        <RecordButton ctx={ctx} />
        <form
          className="search-field"
          role="search"
          onSubmit={(e) => {
            e.preventDefault();
            if (query.trim()) ctx.navigate({ kind: "search", query: query.trim() });
          }}
        >
          <Icon name="search" />
          <input
            ref={searchInput}
            type="search"
            placeholder="Search transcripts"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            aria-label="Search transcripts"
          />
          {query && (
            <button
              type="button"
              className="search-clear"
              aria-label="Clear search"
              title="Clear search"
              onClick={() => {
                setQuery("");
                searchInput.current?.focus();
              }}
            >
              <Icon name="x" />
            </button>
          )}
        </form>
      </div>

      <nav className="nav" aria-label="Main">
        {nav("home", "Home", "home")}
        {nav("ask", "Ask your meetings", "ask")}
        {nav("settings", "Settings", "settings")}
      </nav>

      <div className="meeting-list" aria-label="Meetings">
        {groups.length === 0 && <p className="sidebar-empty">Meetings you record or import are listed here.</p>}
        {groups.map((g) => (
          <section className="list-group" key={g.label} aria-label={g.label}>
            <h2 className="list-label">{g.label}</h2>
            {g.items.map((m) => (
              <div key={m.id} className={cx("meeting-row", activeId === m.id && "active")}>
                {renaming === m.id ? (
                  <RenameInput
                    className="rename-input"
                    value={m.title}
                    label="Meeting name"
                    onDone={(title) => rename(m, title)}
                  />
                ) : (
                  <>
                    <button
                      className="meeting-open"
                      aria-current={activeId === m.id ? "page" : undefined}
                      onClick={() => open(m)}
                      onKeyDown={(e) => {
                        if (e.key === "F2") {
                          e.preventDefault();
                          setRenaming(m.id);
                        }
                      }}
                    >
                      <span className="meeting-title">{m.title}</span>
                      <MeetingMeta meeting={m} />
                    </button>
                    <MenuButton
                      className="row-more"
                      label={`Actions for “${m.title}”`}
                      items={[
                        { label: "Rename", icon: "edit", onSelect: () => setRenaming(m.id) },
                        "separator",
                        {
                          label: "Delete…",
                          icon: "trash",
                          danger: true,
                          disabled: m.id === ctx.recordingId,
                          title: m.id === ctx.recordingId ? "Stop the recording first" : undefined,
                          onSelect: () => remove(m),
                        },
                      ]}
                    >
                      <Icon name="more" />
                    </MenuButton>
                  </>
                )}
              </div>
            ))}
          </section>
        ))}
      </div>

      <UpdateCard updates={updates} recording={!!ctx.recordingId} />
    </aside>
  );
}

function MeetingMeta({ meeting: m }: { meeting: Meeting }) {
  return (
    <span className="meeting-meta">
      <span>{timeLabel(m.created_at)}</span>
      {m.status === "recording" ? (
        <span className="status-rec">· Recording</span>
      ) : m.status === "processing" ? (
        <span className="status-busy">· Transcribing…</span>
      ) : m.status === "error" ? (
        <span className="status-error">· Failed</span>
      ) : (
        m.duration_sec > 0 && <span>· {duration(m.duration_sec)}</span>
      )}
    </span>
  );
}

/** Starts a recording, or shows the one in progress with its running time. */
function RecordButton({ ctx }: { ctx: AppContext }) {
  const [elapsed, setElapsed] = useState<{ sec: number; paused: boolean } | null>(null);
  useEvent("levels", (l) => setElapsed({ sec: l.elapsed, paused: l.paused }));
  if (!ctx.recordingId) {
    return (
      <button
        className="record-button"
        onClick={() => ctx.startRecording()}
        disabled={ctx.updates.installing}
        title={ctx.updates.installing ? INSTALLING_HINT : undefined}
      >
        <span className="lamp" /> New recording
      </button>
    );
  }
  const paused = elapsed?.paused ?? false;
  return (
    <button className="record-button live" onClick={() => ctx.navigate({ kind: "recording", id: ctx.recordingId! })}>
      <span className={cx("lamp", paused ? "paused" : "on")} />
      {paused ? "Paused" : "Recording"}
      {elapsed && <span className="elapsed">{clock(elapsed.sec)}</span>}
    </button>
  );
}
