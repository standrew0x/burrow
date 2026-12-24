import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import type { ReactNode } from "react";

const icons = {
  archive: <><path d="M4 8h16v12H4zM3 4h18v4H3zM10 12h4" /></>,
  arrowDown: <path d="M12 4v15m-5-5 5 5 5-5" />,
  arrowUp: <path d="M12 20V5m-5 5 5-5 5 5" />,
  camera: <><path d="M4 7h4l2-3h4l2 3h4a1 1 0 0 1 1 1v11H3V8a1 1 0 0 1 1-1Z" /><circle cx="12" cy="13" r="3" /></>,
  check: <path d="m5 12 4 4L19 6" />,
  chevron: <path d="m6 9 6 6 6-6" />,
  close: <path d="m6 6 12 12M18 6 6 18" />,
  cloud: <path d="M6.5 18a4.5 4.5 0 0 1-.2-9A6 6 0 0 1 18 10a4 4 0 1 1 0 8Z" />,
  copy: <><rect x="8" y="8" width="12" height="12" rx="2" /><path d="M16 8V6a2 2 0 0 0-2-2H6a2 2 0 0 0-2 2v8a2 2 0 0 0 2 2h2" /></>,
  down: <path d="M12 4v16m-6-6 6 6 6-6" />,
  download: <path d="M12 3v12m-4-4 4 4 4-4M4 16v4h16v-4" />,
  edit: <path d="m14 5 5 5M5 19l4-.8L20 7l-3-3L6 15l-1 4Z" />,
  external: <path d="M13 4h7v7m0-7-9 9m7 1v6H4V6h6" />,
  filter: <path d="M4 6h16M7 12h10m-7 6h4" />,
  folder: <path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2Z" />,
  frameBack: <path d="M6 5v14m12-13L9 12l9 6Z" />,
  frameNext: <path d="M18 5v14M6 6l9 6-9 6Z" />,
  fullscreen: <path d="M4 9V4h5m6 0h5v5m0 6v5h-5m-6 0H4v-5" />,
  fullscreenExit: <path d="M9 4v5H4m16 0h-5V4m0 16v-5h5M4 15h5v5" />,
  grid: <path d="M4 4h6v6H4zM14 4h6v6h-6zM4 14h6v6H4zM14 14h6v6h-6z" />,
  help: <><circle cx="12" cy="12" r="9" /><path d="M9.5 9a2.5 2.5 0 0 1 5 .5c0 1.5-2.5 2-2.5 3.5M12 17h.01" /></>,
  image: <><rect x="3" y="4" width="18" height="16" rx="2" /><path d="m3 16 5-5 4 4 4-5 5 6" /><circle cx="8" cy="8" r=".7" /></>,
  keyboard: <><rect x="2.5" y="6" width="19" height="12" rx="2" /><path d="M6 10h.01m4 0h.01m4 0h.01m4 0h.01M7 14h10" /></>,
  left: <path d="m14 6-6 6 6 6" />,
  link: <path d="m10 13 4-4m-6 7-1 1a4 4 0 1 1-6-6l4-4a4 4 0 0 1 6 0m2 0 1-1a4 4 0 1 1 6 6l-4 4a4 4 0 0 1-6 0" transform="translate(1 1)" />,
  list: <path d="M4 6h3m4 0h9M4 12h3m4 0h9M4 18h3m4 0h9" />,
  menu: <path d="M4 6h16M4 12h16M4 18h16" />,
  moon: <path d="M20 15A8.5 8.5 0 0 1 9 4a8.5 8.5 0 1 0 11 11Z" />,
  more: <><circle cx="5" cy="12" r="1" /><circle cx="12" cy="12" r="1" /><circle cx="19" cy="12" r="1" /></>,
  note: <path d="M5 3h14v12l-5 5H5zM14 20v-5h5M8 8h8m-8 4h5" />,
  play: <path d="M8 5v14l11-7Z" fill="currentColor" stroke="none" />,
  plus: <path d="M12 5v14M5 12h14" />,
  right: <path d="m10 6 6 6-6 6" />,
  scissors: <><circle cx="6" cy="6" r="3" /><circle cx="6" cy="18" r="3" /><path d="m8 8 12 12m-7-7 7-9M8 16l4-4" /></>,
  search: <><circle cx="10.5" cy="10.5" r="5.5" /><path d="m15 15 5 5" /></>,
  sort: <path d="M5 8h14M5 12h10M5 16h6" />,
  stack: <path d="m12 3 9 5-9 5-9-5 9-5ZM3 12l9 5 9-5M3 16l9 5 9-5" />,
  sun: <><circle cx="12" cy="12" r="4" /><path d="M12 2v2m0 16v2M2 12h2m16 0h2M5 5l1.4 1.4m11.2 11.2L19 19M19 5l-1.4 1.4M6.4 17.6 5 19" /></>,
  sync: <path d="M20 4v5h-5m5 0a8.5 8.5 0 0 0-14-3M4 20v-5h5m-5 0a8.5 8.5 0 0 0 14 3" />,
  trash: <path d="M3 6h18M9 6V3h6v3M6 6l1 14h10l1-14M10 10v6m4-6v6" />,
  up: <path d="M12 20V4m-6 6 6-6 6 6" />,
  video: <><rect x="3" y="6" width="13" height="12" rx="2" /><path d="m16 10 5-3v10l-5-3" /></>,
  warning: <><path d="m12 3 10 17H2L12 3ZM12 9v4" /><path d="M12 17h.01" /></>,
  x: <path d="M4 4h4l12 16h-4L4 4Zm0 16 7-8m2-2 7-6" />,
};

export function Icon({ name, size = 18 }: { name: keyof typeof icons; size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor"
      strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true" focusable="false">
      {icons[name]}
    </svg>
  );
}

/** A disclosure with ordinary buttons/fields, so Tab works without menu-specific key rules. */
export function Popover({ label, trigger, children, align = "end", position = "below", buttonClass = "button" }: {
  label: string;
  trigger: ReactNode;
  children: (close: () => void) => ReactNode;
  align?: "start" | "end";
  position?: "above" | "below";
  buttonClass?: string;
}) {
  const id = useId();
  const [open, setOpen] = useState(false);
  const root = useRef<HTMLDivElement>(null);
  const button = useRef<HTMLButtonElement>(null);
  const close = () => {
    setOpen(false);
    button.current?.focus();
  };

  useEffect(() => {
    if (!open) return;
    const onPointerDown = (event: PointerEvent) => {
      if (!root.current?.contains(event.target as Node)) setOpen(false);
    };
    document.addEventListener("pointerdown", onPointerDown, true);
    return () => document.removeEventListener("pointerdown", onPointerDown, true);
  }, [open]);

  return (
    <div className="popover" ref={root} onBlur={(event) => {
      if (event.relatedTarget && !event.currentTarget.contains(event.relatedTarget)) setOpen(false);
    }} onKeyDown={(event) => {
      if (open && event.key === "Escape") {
        event.stopPropagation();
        close();
      }
    }}>
      <button ref={button} type="button" className={buttonClass} aria-label={label} title={label}
        aria-expanded={open} aria-controls={open ? id : undefined} onClick={() => setOpen((v) => !v)}>
        {trigger}
      </button>
      {open && <div id={id} className={`popover__panel popover__panel--${align} popover__panel--${position}`}>{children(close)}</div>}
    </div>
  );
}

/** A menu opened at a point, such as where the right mouse button was pressed. */
export function ContextMenu({ label, x, y, onClose, children }: {
  label: string;
  x: number;
  y: number;
  onClose: () => void;
  children: ReactNode;
}) {
  const root = useRef<HTMLDivElement>(null);
  const close = useRef(onClose);
  close.current = onClose;

  useLayoutEffect(() => {
    const node = root.current;
    if (!node) return;
    const previous = document.activeElement;
    // Keep the whole menu on screen, whichever corner it was opened in.
    node.style.left = `${Math.max(8, Math.min(x, window.innerWidth - node.offsetWidth - 8))}px`;
    node.style.top = `${Math.max(8, Math.min(y, window.innerHeight - node.offsetHeight - 8))}px`;
    node.querySelector<HTMLElement>("button:not(:disabled)")?.focus();

    const onPointerDown = (event: PointerEvent) => {
      if (!node.contains(event.target as Node)) close.current();
    };
    const onLeave = () => close.current();
    document.addEventListener("pointerdown", onPointerDown, true);
    window.addEventListener("resize", onLeave);
    window.addEventListener("blur", onLeave);
    return () => {
      document.removeEventListener("pointerdown", onPointerDown, true);
      window.removeEventListener("resize", onLeave);
      window.removeEventListener("blur", onLeave);
      if (node.contains(document.activeElement) && previous instanceof HTMLElement) previous.focus();
    };
  }, [x, y]);

  return (
    <div ref={root} role="menu" aria-label={label} className="popover__panel contextMenu" onKeyDown={(event) => {
      if (event.key === "Escape" || event.key === "Tab") {
        event.preventDefault();
        event.stopPropagation();
        onClose();
      } else if (event.key === "ArrowDown" || event.key === "ArrowUp") {
        event.preventDefault();
        event.stopPropagation();
        const items = [...event.currentTarget.querySelectorAll<HTMLElement>("button:not(:disabled)")];
        const step = event.key === "ArrowDown" ? 1 : -1;
        items[(items.indexOf(document.activeElement as HTMLElement) + step + items.length) % items.length]?.focus();
      }
    }}>
      {children}
    </div>
  );
}

/** Native modal keeps keyboard focus inside and restores it to the trigger. */
export function Modal({ label, className = "dialog", onClose, children }: {
  label: string;
  className?: string;
  onClose: () => void;
  children: ReactNode;
}) {
  const ref = useRef<HTMLDialogElement>(null);
  const backdropPress = useRef(false);
  useLayoutEffect(() => {
    const node = ref.current;
    node?.showModal();
    node?.querySelector<HTMLElement>("[data-autofocus]")?.focus();
    return () => node?.close();
  }, []);

  return (
    <dialog ref={ref} aria-label={label} className={className}
      onCancel={(event) => { event.preventDefault(); event.stopPropagation(); onClose(); }}
      onPointerDown={(event) => { backdropPress.current = event.target === event.currentTarget; }}
      onClick={(event) => {
        if (backdropPress.current && event.target === event.currentTarget) onClose();
        backdropPress.current = false;
      }}>
      {children}
    </dialog>
  );
}

export function DialogHeader({ title, description, onClose }: { title: string; description?: string; onClose: () => void }) {
  return <div className="dialog__header">
    <div><h2>{title}</h2>{description && <p>{description}</p>}</div>
    <button className="iconButton" type="button" aria-label="Close dialog" title="Close" onClick={onClose}><Icon name="close" /></button>
  </div>;
}
