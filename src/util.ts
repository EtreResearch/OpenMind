import { useEffect, useRef } from "react";
import { on, type Events } from "./api";

/** Subscribe to a backend event for the lifetime of the component. */
export function useEvent<K extends keyof Events>(event: K, cb: (payload: Events[K]) => void) {
  const ref = useRef(cb);
  ref.current = cb;
  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    on(event, (p) => ref.current(p)).then((u) => {
      if (disposed) u();
      else unlisten = u;
    });
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [event]);
}

/** 75 → "1:15", 3725 → "1:02:05". */
export function clock(sec: number): string {
  const s = Math.max(0, Math.floor(sec));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const ss = String(s % 60).padStart(2, "0");
  return h > 0 ? `${h}:${String(m).padStart(2, "0")}:${ss}` : `${m}:${ss}`;
}

export function duration(sec: number): string {
  if (sec < 60) return `${Math.round(sec)} s`;
  const m = Math.round(sec / 60);
  if (m < 60) return `${m} min`;
  return `${Math.floor(m / 60)} h ${m % 60} min`;
}

export function bytes(n: number): string {
  if (n >= 1e9) return `${(n / 1e9).toFixed(2)} GB`;
  if (n >= 1e6) return `${(n / 1e6).toFixed(0)} MB`;
  if (n >= 1e3) return `${(n / 1e3).toFixed(0)} KB`;
  return `${n} B`;
}

export function dayLabel(iso: string): string {
  const d = new Date(iso);
  const today = new Date();
  const yesterday = new Date();
  yesterday.setDate(today.getDate() - 1);
  const tomorrow = new Date();
  tomorrow.setDate(today.getDate() + 1);
  if (d.toDateString() === today.toDateString()) return "Today";
  if (d.toDateString() === yesterday.toDateString()) return "Yesterday";
  if (d.toDateString() === tomorrow.toDateString()) return "Tomorrow";
  return d.toLocaleDateString(undefined, {
    weekday: "short",
    month: "short",
    day: "numeric",
    year: d.getFullYear() === today.getFullYear() ? undefined : "numeric",
  });
}

export function timeLabel(iso: string): string {
  return new Date(iso).toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" });
}

/** Stable colour per speaker label (see --sp-* in styles.css); your own microphone uses the accent. */
export function speakerColor(name: string | null | undefined): string {
  if (!name) return "var(--ink-3)";
  if (name === "You") return "var(--accent-text)";
  const n = /^Speaker (\d+)$/.exec(name);
  let h = n ? Number(n[1]) - 1 : 0;
  if (!n) for (const c of name) h = (h * 31 + c.charCodeAt(0)) >>> 0;
  return `var(--sp-${(h % 8) + 1})`;
}

export function speakerName(name: string | null | undefined): string {
  return name || "Unknown";
}

/** "Mon 21 Dec, 2:49 PM"-style date and time for headers. */
export function dateTimeLabel(iso: string): string {
  return `${dayLabel(iso)}, ${timeLabel(iso)}`;
}

export function cx(...parts: (string | false | null | undefined)[]): string {
  return parts.filter(Boolean).join(" ");
}
