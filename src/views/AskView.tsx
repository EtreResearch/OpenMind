import { useEffect, useRef, useState } from "react";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import type { AppContext } from "../App";
import { api, errorText, type ChatMessage } from "../api";
import { Icon } from "../components/Icon";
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
  const bottom = useRef<HTMLDivElement>(null);

  useEffect(() => {
    api.getChat(meetingId).then(setMessages).catch(() => {});
  }, [meetingId]);

  useEvent("chat-token", (t) => {
    if (t.meeting_id === meetingId) setPending((p) => (p ?? "") + t.token);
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
    if (!question || pending !== null) return;
    setInput("");
    setMessages((m) => [
      ...m,
      { id: -Date.now(), meeting_id: meetingId, role: "user", content: question, created_at: new Date().toISOString() },
    ]);
    setPending("");
    try {
      await api.ask(meetingId, question);
      setMessages(await api.getChat(meetingId));
    } catch (e) {
      ctx.toast(errorText(e), "error");
    } finally {
      setPending(null);
    }
  };

  const clear = async () => {
    await api.clearChat(meetingId);
    setMessages([]);
  };

  if (!ctx.settings.llm.enabled) {
    return (
      <div className={cx(!embedded && "page")}>
        <div className="empty-state">
          <p>Chat needs a language model. OpenMind works with Ollama, LM Studio, llama.cpp or any OpenAI-compatible API.</p>
          <button className="btn" onClick={() => ctx.navigate({ kind: "settings", section: "ai" })}>
            Set up AI
          </button>
        </div>
      </div>
    );
  }

  const prompts = meetingId ? MEETING_PROMPTS : GLOBAL_PROMPTS;

  return (
    <div className={cx("chat", !embedded && "page")}>
      {!embedded && (
        <header className="page-header row">
          <div>
            <h1>Ask your meetings</h1>
            <p className="muted">Answers come from your transcripts, found with full-text search, and cite the meeting.</p>
          </div>
          {messages.length > 0 && (
            <button className="btn" onClick={clear}>
              Clear
            </button>
          )}
        </header>
      )}
      <div className="chat-log">
        {messages.length === 0 && pending === null && (
          <div className="suggestions">
            {prompts.map((p) => (
              <button key={p} className="suggestion" onClick={() => send(p)}>
                {p}
              </button>
            ))}
          </div>
        )}
        {messages.map((m) => (
          <div key={m.id} className={cx("bubble", m.role)}>
            {m.role === "assistant" ? (
              <div className="markdown">
                <ReactMarkdown remarkPlugins={[remarkGfm]}>{m.content}</ReactMarkdown>
              </div>
            ) : (
              m.content
            )}
          </div>
        ))}
        {pending !== null && (
          <div className="bubble assistant">
            {pending ? (
              <div className="markdown">
                <ReactMarkdown remarkPlugins={[remarkGfm]}>{pending}</ReactMarkdown>
              </div>
            ) : (
              <span className="typing">
                <i />
                <i />
                <i />
              </span>
            )}
          </div>
        )}
        <div ref={bottom} />
      </div>
      <form
        className="chat-input"
        onSubmit={(e) => {
          e.preventDefault();
          send(input);
        }}
      >
        <textarea
          rows={1}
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
        <button className="btn primary icon-only" disabled={!input.trim() || pending !== null} title="Send">
          <Icon name="send" />
        </button>
        {embedded && messages.length > 0 && (
          <button type="button" className="btn icon-only" title="Clear conversation" onClick={clear}>
            <Icon name="trash" />
          </button>
        )}
      </form>
    </div>
  );
}
