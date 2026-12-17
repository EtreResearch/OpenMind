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

  useEffect(() => {
    setHits(null);
    api
      .search(query)
      .then(setHits)
      .catch((e) => {
        ctx.toast(errorText(e), "error");
        setHits([]);
      });
  }, [query, ctx]);

  const grouped = new Map<string, SearchHit[]>();
  for (const h of hits ?? []) grouped.set(h.meeting_id, [...(grouped.get(h.meeting_id) ?? []), h]);

  return (
    <div className="page search">
      <header className="page-header">
        <h1>“{query}”</h1>
        <p className="muted">
          {hits === null ? "Searching…" : `${hits.length} result${hits.length === 1 ? "" : "s"} in ${grouped.size} meeting${grouped.size === 1 ? "" : "s"}`}
        </p>
      </header>
      {[...grouped.values()].map((list) => (
        <section className="card search-group" key={list[0].meeting_id}>
          <h3>
            <a onClick={() => ctx.navigate({ kind: "meeting", id: list[0].meeting_id })}>{list[0].meeting_title}</a>
            <span className="muted small"> · {dayLabel(list[0].created_at)}</span>
          </h3>
          <ul>
            {list.map((h, i) => (
              <li key={h.segment_id ?? `t${i}`}>
                <a
                  className="search-hit"
                  onClick={() => ctx.navigate({ kind: "meeting", id: h.meeting_id, seek: h.start ?? undefined })}
                >
                  {h.start !== null && <span className="mono muted">{clock(h.start)}</span>}
                  {h.speaker && <strong>{speakerName(h.speaker)}:</strong>}
                  <span>
                    <Snippet text={h.snippet} />
                  </span>
                </a>
              </li>
            ))}
          </ul>
        </section>
      ))}
      {hits?.length === 0 && <div className="empty-state">No matches. Try fewer or different words.</div>}
    </div>
  );
}
