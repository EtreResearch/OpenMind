import { useEffect, useRef, useState } from "react";
import { cx } from "../util";
import { Icon } from "./Icon";

/**
 * A text field for a new name. Enter or leaving the field saves, Escape cancels.
 * `onDone` gets the trimmed name, or null when nothing should change.
 */
export function RenameInput({
  value,
  onDone,
  className,
  label = "Name",
}: {
  value: string;
  onDone: (name: string | null) => void;
  className?: string;
  label?: string;
}) {
  const [draft, setDraft] = useState(value);
  const finished = useRef(false);
  const finish = (name: string | null) => {
    if (finished.current) return;
    finished.current = true;
    const t = name?.trim() ?? "";
    onDone(t && t !== value ? t : null);
  };
  return (
    <input
      className={className}
      value={draft}
      aria-label={label}
      maxLength={200}
      autoFocus
      onFocus={(e) => e.currentTarget.select()}
      onChange={(e) => setDraft(e.target.value)}
      onBlur={() => finish(draft)}
      onClick={(e) => e.stopPropagation()}
      onKeyDown={(e) => {
        e.stopPropagation();
        if (e.key === "Enter") finish(draft);
        if (e.key === "Escape") finish(null);
      }}
    />
  );
}

/** A page title that turns into a text field when clicked. */
export function EditableTitle({
  value,
  onSave,
  label = "Meeting name",
}: {
  value: string;
  onSave: (name: string) => Promise<unknown> | void;
  label?: string;
}) {
  const [editing, setEditing] = useState(false);
  // Show the new name straight away, while it is being saved.
  const [shown, setShown] = useState(value);
  useEffect(() => setShown(value), [value]);
  if (editing) {
    return (
      <RenameInput
        className="title-input"
        value={shown}
        label={label}
        onDone={async (name) => {
          setEditing(false);
          if (!name) return;
          setShown(name);
          try {
            await onSave(name);
          } catch {
            setShown(value);
          }
        }}
      />
    );
  }
  return (
    <h1 className={cx("page-title")}>
      <button className="title-button" onClick={() => setEditing(true)} title="Rename">
        <span className="label">{shown}</span>
        <Icon name="edit" />
        <span className="visually-hidden">Rename</span>
      </button>
    </h1>
  );
}
