import { Fragment, useEffect, useState } from "react";
import type { AppContext } from "../App";
import { api, errorText, type SearchHit } from "../api";
import { clock, dayLabel, speakerName } from "../util";

/** Render a snippet where matches are wrapped in [[ ]]. */
function Snippet({ text }: { text: string }) {
  const parts = text.split(/(\[\[.*?\]\])/g);
  return (
    <>
      {parts.map((p, i) =>
        p.startsWith("[[") && p.endsWith("]]") ? <mark key={i}>{p.slice(2, -2)}</mark> : <Fragment key={i}>{p}</Fragment>,
      )}
    </>
  );
}

export default function SearchView({ ctx, query }: { ctx: AppContext; query: string }) {
  const [hits, setHits] = useState<SearchHit[] | null>(null);
  const toast = ctx.toast;

  useEffect(() => {
    setHits(null);
    api
      .search(query)
      .then(setHits)
      .catch((e) => {
        toast(errorText(e), "error");
        setHits([]);
      });
  }, [query, toast]);

  const grouped = new Map<string, SearchHit[]>();
  for (const h of hits ?? []) grouped.set(h.meeting_id, [...(grouped.get(h.meeting_id) ?? []), h]);

  return (
    <div className="page search">
      <header className="page-header">
        <div>
          <h1 className="page-title">Results for “{query}”</h1>
          <p className="page-sub num" role="status">
            {hits === null
              ? "Searching…"
              : hits.length === 0
                ? "No matches"
                : `${hits.length} match${hits.length === 1 ? "" : "es"} in ${grouped.size} meeting${grouped.size === 1 ? "" : "s"}`}
          </p>
        </div>
      </header>
      {[...grouped.values()].map((list) => (
        <section className="result-group" key={list[0].meeting_id}>
          <h2>
            <a onClick={() => ctx.navigate({ kind: "meeting", id: list[0].meeting_id })}>{list[0].meeting_title}</a>
            <span>{dayLabel(list[0].created_at)}</span>
          </h2>
          <ul className="hits">
            {list.map((h, i) => (
              <li key={h.segment_id ?? `t${i}`}>
                <button
                  className="hit"
                  onClick={() => ctx.navigate({ kind: "meeting", id: h.meeting_id, seek: h.start ?? undefined })}
                >
                  <span className="num">{h.start !== null ? clock(h.start) : ""}</span>
                  <span>
                    {h.speaker && <strong>{speakerName(h.speaker)}</strong>}
                    <Snippet text={h.snippet} />
                  </span>
                </button>
              </li>
            ))}
          </ul>
        </section>
      ))}
      {hits?.length === 0 && (
        <div className="empty">
          <p>Nothing in your transcripts, notes or summaries matches. Try fewer words, or a different spelling of a name.</p>
        </div>
      )}
    </div>
  );
}
