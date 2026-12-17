import { cx } from "../util";

export interface Toast {
  id: number;
  text: string;
  kind: "info" | "error" | "success";
}

export default function Toasts({ toasts }: { toasts: Toast[] }) {
  return (
    <div className="toasts" role="status" aria-live="polite">
      {toasts.map((t) => (
        <div key={t.id} className={cx("toast", `toast-${t.kind}`)}>
          {t.text}
        </div>
      ))}
    </div>
  );
}
