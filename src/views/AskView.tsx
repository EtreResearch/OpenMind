import { useEffect, useRef, useState } from "react";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import type { AppContext } from "../App";
import { api, errorText, type AiStage, type ChatMessage } from "../api";
import { AiModelNeeded, needsAiModel, stageLabel } from "../components/AiModel";
import { Icon } from "../components/Icon";
import { INSTALLING_HINT } from "../components/Updates";
import { cx, useEvent } from "../util";

const GLOBAL_PROMPTS = [
  "What action items were assigned to me this week?",
  "What did we decide about the budget?",
  "Summarise my meetings from yesterday.",
];
const MEETING_PROMPTS = ["What are the action items and owners?", "What questions were left open?", "Write a follow-up email."];

export default function AskView({ ctx, meetingId, embedded }: { ctx: AppContext; meetingId: string | null; embedded?: boolean }) {
  const [messages, setMessages] = useState<ChatMessage[]>([]);
  const [input, setInput] = useState("");
  const [pending, setPending] = useState<string | null>(null);
  const [stage, setStage] = useState<AiStage | null>(null);
  const bottom = useRef<HTMLDivElement>(null);

  useEffect(() => {
    api.getChat(meetingId).then(setMessages).catch(() => {});
  }, [meetingId]);

  useEvent("chat-token", (t) => {
    if (t.meeting_id === meetingId) setPending((p) => (p ?? "") + t.token);
  });
  useEvent("chat-stage", (s) => {
    if (s.meeting_id !== meetingId) return;
    setPending((p) => p ?? "");
    setStage(s);
  });
  // The answer may finish after this view was closed and reopened: reload from the database.
  useEvent("chat-done", (d) => {
    if (d.meeting_id !== meetingId) return;
    setPending(null);
    api.getChat(meetingId).then(setMessages).catch(() => {});
  });

  useEffect(() => {
    bottom.current?.scrollIntoView({ block: "end" });
  }, [messages, pending]);

  const send = async (q: string) => {
    const question = q.trim();
    if (!question || pending !== null || ctx.updates.installing) return;
    setInput("");
    setMessages((m) => [
      ...m,
      { id: -Date.now(), meeting_id: meetingId, role: "user", content: question, created_at: new Date().toISOString() },
    ]);
    setPending("");
    setStage(null);
    try {
      await api.ask(meetingId, question);
      setMessages(await api.getChat(meetingId));
    } catch (e) {
      ctx.toast(errorText(e), "error");
      // Show what was saved: a refused question was not.
      api.getChat(meetingId).then(setMessages).catch(() => {});
    } finally {
      setPending(null);
    }
  };

  const clear = async () => {
    await api.clearChat(meetingId);
    setMessages([]);
  };

  // Earlier answers stay readable without a model.
  const missing = needsAiModel(ctx) && messages.length === 0;
  if (!ctx.settings.llm.enabled || missing) {
    return (
      <div className={cx(!embedded && "page")}>
        {!embedded && (
          <header className="page-header">
            <h1 className="page-title">Ask your meetings</h1>
          </header>
        )}
        {missing ? (
          <AiModelNeeded ctx={ctx} title="Ask needs an AI model">
            It answers questions from your transcripts. It runs on this computer, so they never leave it.
          </AiModelNeeded>
        ) : (
          <div className="empty">
            <strong>Ask is off</strong>
            <p>An AI model on this computer can answer questions from your transcripts. Turn it on in Settings.</p>
            <button className="btn" onClick={() => ctx.navigate({ kind: "settings", section: "ai" })}>
              Set up summaries and chat
            </button>
          </div>
        )}
      </div>
    );
  }

  const prompts = meetingId ? MEETING_PROMPTS : GLOBAL_PROMPTS;

  return (
    <div className={cx("chat", !embedded && "page")}>
      {!embedded && (
        <header className="page-header">
          <div>
            <h1 className="page-title">Ask your meetings</h1>
            <p className="page-sub">Answers come from your transcripts and name the meeting they come from.</p>
          </div>
          {messages.length > 0 && (
            <button className="btn" onClick={clear}>
              Clear conversation
            </button>
          )}
        </header>
      )}
      <div className="chat-log" aria-live="polite">
        {messages.length === 0 && pending === null && (
          <div className="suggestions">
            <p>Try asking</p>
            {prompts.map((p) => (
              <button
                key={p}
                className="btn"
                onClick={() => send(p)}
                disabled={ctx.updates.installing}
                title={ctx.updates.installing ? INSTALLING_HINT : undefined}
              >
                {p}
              </button>
            ))}
          </div>
        )}
        {messages.map((m) =>
          m.role === "assistant" ? (
            <div key={m.id} className="msg-assistant prose">
              <ReactMarkdown remarkPlugins={[remarkGfm]}>{m.content}</ReactMarkdown>
            </div>
          ) : (
            <div key={m.id} className="msg-user">
              {m.content}
            </div>
          ),
        )}
        {pending !== null && (
          <div className="msg-assistant prose">
            {pending ? (
              <ReactMarkdown remarkPlugins={[remarkGfm]}>{pending}</ReactMarkdown>
            ) : (
              <span className="typing" role="status">
                <i />
                <i />
                <i />
                {stage && <span className="stage">{stageLabel(stage, meetingId ? "the transcript" : "your meetings")}</span>}
              </span>
            )}
          </div>
        )}
        <div ref={bottom} />
      </div>
      <form
        className="composer"
        onSubmit={(e) => {
          e.preventDefault();
          send(input);
        }}
      >
        <textarea
          rows={1}
          aria-label="Question"
          value={input}
          placeholder={meetingId ? "Ask about this meeting…" : "Ask anything about your meetings…"}
          onChange={(e) => setInput(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter" && !e.shiftKey) {
              e.preventDefault();
              send(input);
            }
          }}
        />
        <button
          className="btn primary icon"
          disabled={!input.trim() || pending !== null || ctx.updates.installing}
          title={ctx.updates.installing ? INSTALLING_HINT : "Ask"}
          aria-label="Ask"
        >
          <Icon name="send" />
        </button>
        {embedded && messages.length > 0 && (
          <button type="button" className="btn icon" title="Clear conversation" aria-label="Clear conversation" onClick={clear}>
            <Icon name="trash" />
          </button>
        )}
      </form>
    </div>
  );
}
