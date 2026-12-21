import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { cx } from "../util";
import { Icon } from "./Icon";

export type MenuEntry =
  | { label: string; icon?: string; onSelect: () => void; danger?: boolean; disabled?: boolean; title?: string }
  | "separator";

/**
 * A button that opens a menu of actions. The menu is placed next to the button in a layer above
 * the page (so scrolling lists don't clip it) and works with the keyboard: arrows, Home/End,
 * Enter, Escape.
 */
export function MenuButton({
  label,
  items,
  className,
  children,
  disabled,
  align = "end",
}: {
  /** Accessible name and tooltip, e.g. "Actions for Weekly sync". */
  label: string;
  items: MenuEntry[];
  className?: string;
  children: ReactNode;
  disabled?: boolean;
  align?: "start" | "end";
}) {
  const button = useRef<HTMLButtonElement>(null);
  const [open, setOpen] = useState(false);
  return (
    <>
      <button
        ref={button}
        type="button"
        className={className}
        aria-label={label}
        title={label}
        aria-haspopup="menu"
        aria-expanded={open}
        disabled={disabled}
        onClick={(e) => {
          e.stopPropagation();
          setOpen((o) => !o);
        }}
      >
        {children}
      </button>
      {open && button.current && (
        <Menu
          anchor={button.current}
          items={items}
          align={align}
          onClose={(refocus) => {
            setOpen(false);
            if (refocus) button.current?.focus();
          }}
        />
      )}
    </>
  );
}

function Menu({
  anchor,
  items,
  align,
  onClose,
}: {
  anchor: HTMLElement;
  items: MenuEntry[];
  align: "start" | "end";
  onClose: (refocus: boolean) => void;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const [pos, setPos] = useState<{ top: number; left: number } | null>(null);

  useLayoutEffect(() => {
    const menu = ref.current!;
    const a = anchor.getBoundingClientRect();
    const m = menu.getBoundingClientRect();
    const gap = 4;
    let top = a.bottom + gap;
    if (top + m.height > window.innerHeight - 8) top = Math.max(8, a.top - m.height - gap);
    let left = align === "end" ? a.right - m.width : a.left;
    left = Math.min(Math.max(8, left), window.innerWidth - m.width - 8);
    setPos({ top, left });
    menu.querySelector<HTMLButtonElement>("[role=menuitem]:not(:disabled)")?.focus();
  }, [anchor, align]);

  useEffect(() => {
    const away = (e: PointerEvent) => {
      if (!ref.current?.contains(e.target as Node) && !anchor.contains(e.target as Node)) onClose(false);
    };
    const close = () => onClose(false);
    // Scrolling the list under an open menu would leave it floating in the wrong place. Other
    // scrolling (a live transcript moving on) doesn't matter.
    const scrolled = (e: Event) => {
      const t = e.target;
      if (t instanceof Node && t.contains(anchor)) close();
    };
    document.addEventListener("pointerdown", away, true);
    window.addEventListener("resize", close);
    window.addEventListener("blur", close);
    document.addEventListener("scroll", scrolled, true);
    return () => {
      document.removeEventListener("pointerdown", away, true);
      window.removeEventListener("resize", close);
      window.removeEventListener("blur", close);
      document.removeEventListener("scroll", scrolled, true);
    };
  }, [anchor, onClose]);

  const onKeyDown = (e: React.KeyboardEvent) => {
    const buttons = [...ref.current!.querySelectorAll<HTMLButtonElement>("[role=menuitem]:not(:disabled)")];
    const i = buttons.indexOf(document.activeElement as HTMLButtonElement);
    const go = (n: number) => buttons[(n + buttons.length) % buttons.length]?.focus();
    if (e.key === "ArrowDown") go(i + 1);
    else if (e.key === "ArrowUp") go(i - 1);
    else if (e.key === "Home") go(0);
    else if (e.key === "End") go(buttons.length - 1);
    else if (e.key === "Escape") onClose(true);
    else if (e.key === "Tab") onClose(false);
    else return;
    e.preventDefault();
    e.stopPropagation();
  };

  return createPortal(
    <div
      ref={ref}
      className="menu"
      role="menu"
      style={pos ? { top: pos.top, left: pos.left } : { top: 0, left: 0, visibility: "hidden" }}
      onKeyDown={onKeyDown}
    >
      {items.map((item, i) =>
        item === "separator" ? (
          <div key={i} role="separator" />
        ) : (
          <button
            key={item.label}
            type="button"
            role="menuitem"
            className={cx(item.danger && "danger")}
            disabled={item.disabled}
            title={item.title}
            onClick={(e) => {
              e.stopPropagation();
              onClose(false);
              item.onSelect();
            }}
          >
            {item.icon && <Icon name={item.icon} />}
            {item.label}
          </button>
        ),
      )}
    </div>,
    document.body,
  );
}
