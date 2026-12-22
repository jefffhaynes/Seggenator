// Small building blocks shared by every view: icon buttons with tooltips, menus, segmented
// controls, resizable splits and empty states.

import {
  Children,
  Component,
  cloneElement,
  isValidElement,
  useCallback,
  useEffect,
  useId,
  useRef,
  useState,
  type KeyboardEvent,
  type ReactElement,
  type ReactNode,
} from "react";
import { paneSizes } from "./lib/split";

declare module "react" {
  // Interest invokers and command invokers are newer than React's DOM types.
  interface ButtonHTMLAttributes<T> extends HTMLAttributes<T> {
    interestfor?: string;
    commandfor?: string;
    command?: string;
  }
}

/** A tooltip: a hint popover that opens while its trigger is hovered or focused. */
export function Tip({ id, children }: { id: string; children: ReactNode }) {
  return (
    <div popover="hint" id={id} className="tip" role="tooltip">
      {children}
    </div>
  );
}

export function IconButton({
  label,
  shortcut,
  children,
  pressed,
  small,
  className,
  ...rest
}: {
  label: string;
  shortcut?: string;
  children: ReactNode;
  pressed?: boolean;
  small?: boolean;
} & Omit<React.ButtonHTMLAttributes<HTMLButtonElement>, "children">) {
  const id = useId();
  return (
    <>
      <button
        type="button"
        className={`icon-btn${small ? " small" : ""}${className ? ` ${className}` : ""}`}
        aria-label={label}
        aria-pressed={pressed}
        interestfor={id}
        {...rest}
      >
        {children}
      </button>
      <Tip id={id}>
        {label}
        {shortcut && <kbd>{shortcut}</kbd>}
      </Tip>
    </>
  );
}

/** A button that opens a menu of commands. Arrow keys move between items. */
export function Menu({
  trigger,
  label,
  children,
  className = "btn small",
}: {
  trigger: ReactNode;
  label: string;
  children: ReactNode;
  className?: string;
}) {
  const id = useId();
  const menuRef = useRef<HTMLDivElement>(null);
  const [open, setOpen] = useState(false);

  useEffect(() => {
    const el = menuRef.current;
    if (!el) return;
    const onToggle = (e: Event) => {
      const isOpen = (e as ToggleEvent).newState === "open";
      setOpen(isOpen);
      if (isOpen) items(el)[0]?.focus();
    };
    el.addEventListener("toggle", onToggle);
    return () => el.removeEventListener("toggle", onToggle);
  }, []);

  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    const list = items(menuRef.current!);
    const i = list.indexOf(document.activeElement as HTMLElement);
    const move = (to: number) => {
      e.preventDefault();
      list[(to + list.length) % list.length]?.focus();
    };
    if (e.key === "ArrowDown") move(i + 1);
    else if (e.key === "ArrowUp") move(i - 1);
    else if (e.key === "Home") move(0);
    else if (e.key === "End") move(list.length - 1);
  };

  const close = () => menuRef.current?.hidePopover();

  return (
    <>
      <button
        type="button"
        className={className}
        aria-haspopup="menu"
        aria-expanded={open}
        aria-label={typeof trigger === "string" ? undefined : label}
        popoverTarget={id}
      >
        {trigger}
      </button>
      <div
        id={id}
        popover="auto"
        className="menu"
        role="menu"
        aria-label={label}
        ref={menuRef}
        onKeyDown={onKeyDown}
        onClick={(e) => {
          if ((e.target as HTMLElement).closest("[role^=menuitem]") && !(e.target as HTMLElement).closest("[data-keep-open]")) close();
        }}
      >
        {children}
      </div>
    </>
  );
}

function items(menu: HTMLElement): HTMLElement[] {
  return [...menu.querySelectorAll<HTMLElement>("[role^=menuitem]:not([disabled])")];
}

export function MenuItem({
  children,
  onSelect,
  checked,
  hint,
  disabled,
  keepOpen,
}: {
  children: ReactNode;
  onSelect: () => void;
  checked?: boolean;
  hint?: ReactNode;
  disabled?: boolean;
  keepOpen?: boolean;
}) {
  return (
    <button
      type="button"
      role={checked === undefined ? "menuitem" : "menuitemcheckbox"}
      aria-checked={checked}
      disabled={disabled}
      data-keep-open={keepOpen ? "" : undefined}
      onClick={onSelect}
    >
      {checked !== undefined && <span className="check">{checked ? "✓" : ""}</span>}
      {children}
      {hint && <span className="hint">{hint}</span>}
    </button>
  );
}

export function MenuSeparator() {
  return <div className="sep" role="separator" />;
}

export function MenuLabel({ children }: { children: ReactNode }) {
  return <div className="label">{children}</div>;
}

export function Segmented<T extends string>({
  value,
  options,
  onChange,
  label,
}: {
  value: T;
  options: Array<{ value: T; label: ReactNode; title?: string }>;
  onChange: (v: T) => void;
  label: string;
}) {
  return (
    <div className="seg" role="group" aria-label={label}>
      {options.map((o) => (
        <button
          key={o.value}
          type="button"
          aria-pressed={value === o.value}
          title={o.title}
          onClick={() => onChange(o.value)}
        >
          {o.label}
        </button>
      ))}
    </div>
  );
}

/**
 * Two or more panes with draggable gutters between them. Sizes are fractions of the
 * container and are remembered under `storageKey`.
 */
export function Split({
  children,
  direction = "row",
  initial,
  storageKey,
  min = 120,
}: {
  children: ReactNode;
  direction?: "row" | "col";
  initial: number[];
  storageKey: string;
  min?: number;
}) {
  const panes = Children.toArray(children).filter(Boolean);
  const load = () => paneSizes(localStorage.getItem(`split:${storageKey}`), initial);
  const [sizes, setSizes] = useState<number[]>(load);
  // A pane was added or removed: the sizes in use are for another number of panes.
  if (sizes.length !== initial.length) setSizes(load());
  const ref = useRef<HTMLDivElement>(null);
  const [dragging, setDragging] = useState<number | null>(null);

  useEffect(() => {
    // A pane on its own has no size to choose, and must not replace the sizes chosen for
    // when it has company.
    if (sizes.length > 1) localStorage.setItem(`split:${storageKey}`, JSON.stringify(sizes));
  }, [sizes, storageKey]);

  const startDrag = useCallback(
    (i: number, e: React.PointerEvent) => {
      const el = ref.current;
      if (!el) return;
      e.preventDefault();
      const rect = el.getBoundingClientRect();
      const total = direction === "row" ? rect.width : rect.height;
      const startPos = direction === "row" ? e.clientX : e.clientY;
      const start = [...sizes];
      setDragging(i);
      const move = (ev: PointerEvent) => {
        const delta = ((direction === "row" ? ev.clientX : ev.clientY) - startPos) / total;
        const minFrac = min / total;
        const pair = start[i] + start[i + 1];
        const a = Math.min(Math.max(start[i] + delta, minFrac), pair - minFrac);
        const next = [...start];
        next[i] = a;
        next[i + 1] = pair - a;
        setSizes(next);
      };
      const up = () => {
        setDragging(null);
        window.removeEventListener("pointermove", move);
        window.removeEventListener("pointerup", up);
      };
      window.addEventListener("pointermove", move);
      window.addEventListener("pointerup", up);
    },
    [direction, min, sizes],
  );

  const onGutterKey = (i: number, e: KeyboardEvent) => {
    const step = e.shiftKey ? 0.1 : 0.02;
    const dir = (direction === "row" ? ["ArrowLeft", "ArrowRight"] : ["ArrowUp", "ArrowDown"]).indexOf(e.key);
    if (dir < 0) return;
    e.preventDefault();
    const delta = dir === 0 ? -step : step;
    setSizes((s) => {
      const next = [...s];
      const pair = s[i] + s[i + 1];
      next[i] = Math.min(Math.max(s[i] + delta, 0.05), pair - 0.05);
      next[i + 1] = pair - next[i];
      return next;
    });
  };

  const out: ReactNode[] = [];
  panes.forEach((pane, i) => {
    out.push(
      <div key={`p${i}`} className="pane" style={{ flex: `${sizes[i] ?? 1} 1 0` }}>
        {pane}
      </div>,
    );
    if (i < panes.length - 1) {
      out.push(
        <div
          key={`g${i}`}
          className="gutter"
          role="separator"
          aria-orientation={direction === "row" ? "vertical" : "horizontal"}
          aria-valuenow={Math.round((sizes[i] ?? 0) * 100)}
          tabIndex={0}
          data-dragging={dragging === i}
          onPointerDown={(e) => startDrag(i, e)}
          onKeyDown={(e) => onGutterKey(i, e)}
        />,
      );
    }
  });
  return (
    <div ref={ref} className={`split${direction === "col" ? " col" : ""}`}>
      {out}
    </div>
  );
}

export function Empty({
  icon,
  title,
  children,
  action,
}: {
  icon?: ReactNode;
  title: string;
  children?: ReactNode;
  action?: ReactNode;
}) {
  return (
    <div className="empty">
      {icon && <div className="icon">{icon}</div>}
      <h3>{title}</h3>
      {children && <p>{children}</p>}
      {action}
    </div>
  );
}

export function Tabs<T extends string>({
  value,
  onChange,
  tabs,
  label,
  extra,
}: {
  value: T;
  onChange: (v: T) => void;
  tabs: Array<{ value: T; label: ReactNode }>;
  label: string;
  extra?: ReactNode;
}) {
  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    const i = tabs.findIndex((t) => t.value === value);
    if (e.key === "ArrowRight") onChange(tabs[(i + 1) % tabs.length].value);
    else if (e.key === "ArrowLeft") onChange(tabs[(i - 1 + tabs.length) % tabs.length].value);
  };
  return (
    <div className="tabs" role="tablist" aria-label={label} onKeyDown={onKeyDown}>
      {tabs.map((t) => (
        <button
          key={t.value}
          type="button"
          role="tab"
          aria-selected={t.value === value}
          tabIndex={t.value === value ? 0 : -1}
          onClick={() => onChange(t.value)}
        >
          {t.label}
        </button>
      ))}
      {extra && (
        <>
          <span style={{ flex: 1 }} />
          {extra}
        </>
      )}
    </div>
  );
}

/** Clones a single child element with extra props; used to wire triggers. */
export function withProps(child: ReactNode, props: Record<string, unknown>) {
  return isValidElement(child) ? cloneElement(child as ReactElement<Record<string, unknown>>, props) : child;
}

/** Runs `fn` when the person presses `key` anywhere outside a text field. */
export function useHotkey(key: string, fn: (e: globalThis.KeyboardEvent) => void, deps: unknown[] = []) {
  useEffect(() => {
    const onKey = (e: globalThis.KeyboardEvent) => {
      const target = e.target as HTMLElement;
      const typing = target.closest("input, textarea, select, [contenteditable=true]");
      // A punctuation key such as "/" takes Shift on some layouts (Shift+7 on a German one),
      // so Shift does not count for it.
      const punctuation = e.key.length === 1 && !/[\p{L}\p{N}]/u.test(e.key);
      const shift = e.shiftKey && !punctuation;
      const combo = [e.ctrlKey || e.metaKey ? "Mod" : "", shift ? "Shift" : "", e.altKey ? "Alt" : "", e.key]
        .filter(Boolean)
        .join("+");
      if (combo !== key) return;
      if (typing && !key.startsWith("Mod+") && !key.startsWith("F")) return;
      fn(e);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, deps);
}

/**
 * Keeps a failure in one view from blanking the whole window: shows what went wrong and
 * a button to draw the view again. `resetKey` changing (such as switching views) also
 * clears the error.
 */
export class ViewBoundary extends Component<{ children: ReactNode; resetKey?: unknown }, { error?: Error }> {
  state: { error?: Error } = {};

  static getDerivedStateFromError(error: Error) {
    return { error };
  }

  componentDidCatch(error: Error) {
    console.error("view failed", error);
  }

  componentDidUpdate(prev: { resetKey?: unknown }) {
    if (prev.resetKey !== this.props.resetKey && this.state.error) this.setState({ error: undefined });
  }

  render() {
    if (!this.state.error) return this.props.children;
    return (
      <Empty
        title="This view hit a problem"
        action={
          <button type="button" className="btn" onClick={() => this.setState({ error: undefined })}>
            Show it again
          </button>
        }
      >
        {this.state.error.message}
      </Empty>
    );
  }
}
