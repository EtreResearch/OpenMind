import type { AutoStopEvent } from "../api";

/** Seconds between "the meeting seems over" and the recording stopping (AUTO_STOP_COUNTDOWN). */
const COUNTDOWN = 20;

/** What ended, in a few words: "The Zoom call ended". */
export function autoStopReason(e: AutoStopEvent, silenceMinutes: number): string {
  switch (e.reason) {
    case "call_ended":
      return e.app && e.app !== "Browser" ? `The ${e.app} call ended` : "The call ended";
    case "event_ended":
      return "The calendar event is over and the room is quiet";
    case "silence":
      return `No one has spoken for ${silenceMinutes} minute${silenceMinutes === 1 ? "" : "s"}`;
  }
}

/** Counts down to the automatic stop, above whatever page is open. */
export function AutoStopBanner({
  event,
  silenceMinutes,
  onKeep,
  onStop,
}: {
  event: AutoStopEvent;
  silenceMinutes: number;
  onKeep: () => void;
  onStop: () => void;
}) {
  return (
    <div className="autostop">
      <div className="grow" role="alert">
        <strong>{autoStopReason(event, silenceMinutes)}</strong>
        <span className="notice-sub">
          OpenMind will stop recording and finish the transcript. Still in the meeting? Keep recording.
        </span>
      </div>
      <span className="count" title="Seconds until the recording stops">
        {event.seconds}s
      </span>
      <button className="btn primary" onClick={onKeep}>
        Keep recording
      </button>
      <button className="btn" onClick={onStop}>
        Stop now
      </button>
      <div className="drain" style={{ width: `${Math.min(100, (event.seconds / COUNTDOWN) * 100)}%` }} />
    </div>
  );
}
