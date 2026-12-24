import { useEffect, useRef, useState } from "react";
import type { KeyboardEvent as ReactKeyboardEvent, PointerEvent as ReactPointerEvent } from "react";

import { thumbUrl } from "./api";
import type { Board } from "./types";
import { ContextMenu, Icon } from "./ui";

/** Pointer travel, in pixels, that turns a press on a board into a drag. */
const DRAG_THRESHOLD = 5;
/** How close to the edge of the sidebar a drag starts scrolling it. */
const SCROLL_EDGE = 28;

/** The boards in the sidebar: open, reorder, rename and delete them. */
export function BoardList({ boards, activeId, onOpen, onReorder, onRename, onDelete }: {
  boards: Board[];
  activeId: number | null;
  onOpen: (id: number) => void;
  onReorder: (boards: Board[]) => void;
  onRename: (board: Board) => void;
  onDelete: (board: Board) => void;
}) {
  const list = useRef<HTMLElement>(null);
  /** The board being dragged, and the gap it would drop into: 0 is above the first. */
  const [drag, setDrag] = useState<{ id: number; gap: number } | null>(null);
  const [menu, setMenu] = useState<{ id: number; x: number; y: number } | null>(null);
  const stopDrag = useRef<(() => void) | null>(null);
  useEffect(() => () => stopDrag.current?.(), []);

  const moveTo = (id: number, gap: number) => {
    const from = boards.findIndex((board) => board.id === id);
    const to = gap > from ? gap - 1 : gap;
    if (from < 0 || to === from || to < 0 || to >= boards.length) return;
    const next = [...boards];
    next.splice(to, 0, ...next.splice(from, 1));
    onReorder(next);
  };

  // Tauri's file drop takes over the webview's own drag and drop on Windows,
  // so the drag is followed with plain pointer events.
  const startDrag = (event: ReactPointerEvent, id: number) => {
    // A touch on the list scrolls it. The menu moves boards there.
    if (event.button !== 0 || event.pointerType === "touch" || boards.length < 2) return;
    const startY = event.clientY;
    const scroller = list.current?.closest(".rail__scroll");
    let gap: number | null = null;

    const onMove = (move: PointerEvent) => {
      if (gap === null && Math.abs(move.clientY - startY) < DRAG_THRESHOLD) return;
      if (scroller) {
        const edge = scroller.getBoundingClientRect();
        if (move.clientY < edge.top + SCROLL_EDGE) scroller.scrollBy(0, -8);
        else if (move.clientY > edge.bottom - SCROLL_EDGE) scroller.scrollBy(0, 8);
      }
      const rows = [...(list.current?.querySelectorAll(".rail__board") ?? [])];
      gap = rows.filter((row) => {
        const box = row.getBoundingClientRect();
        return move.clientY > box.top + box.height / 2;
      }).length;
      setDrag({ id, gap });
    };
    const stop = () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      window.removeEventListener("pointercancel", stop);
      window.removeEventListener("keydown", onKey, true);
      stopDrag.current = null;
      setDrag(null);
    };
    const onUp = () => {
      const dropped = gap;
      stop();
      if (dropped === null) return;
      // Letting go over a board also clicks it, which would open it.
      const swallow = (click: Event) => { click.stopPropagation(); click.preventDefault(); };
      window.addEventListener("click", swallow, { capture: true, once: true });
      window.setTimeout(() => window.removeEventListener("click", swallow, true));
      moveTo(id, dropped);
    };
    const onKey = (key: KeyboardEvent) => {
      if (key.key !== "Escape" || gap === null) return;
      key.preventDefault();
      key.stopPropagation();
      stop();
    };

    stopDrag.current?.();
    stopDrag.current = stop;
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
    window.addEventListener("pointercancel", stop);
    window.addEventListener("keydown", onKey, true);
  };

  const onKeyDown = (event: ReactKeyboardEvent, id: number, index: number) => {
    if (!event.altKey || (event.key !== "ArrowUp" && event.key !== "ArrowDown")) return;
    event.preventDefault();
    event.stopPropagation();
    moveTo(id, event.key === "ArrowUp" ? index - 1 : index + 2);
  };

  const menuIndex = boards.findIndex((board) => board.id === menu?.id);
  const menuBoard = boards[menuIndex];
  const dragFrom = boards.findIndex((board) => board.id === drag?.id);
  // Dropping into the gap on either side of itself leaves a board in place.
  const gap = drag && drag.gap !== dragFrom && drag.gap !== dragFrom + 1 ? drag.gap : null;

  return (
    <nav className={`rail__nav${drag ? " rail__nav--dragging" : ""}`} aria-labelledby="boards-heading" ref={list}>
      {boards.length === 0 && <p className="rail__empty">Create a board to group references for a project.</p>}
      {boards.map((board, index) => {
        const active = activeId === board.id;
        const state = [
          drag?.id === board.id && "rail__board--dragged",
          menuBoard?.id === board.id && "rail__board--menu",
          gap === index && "rail__board--dropAbove",
          gap === boards.length && index === boards.length - 1 && "rail__board--dropBelow",
        ].filter(Boolean).join(" ");
        return (
          <div className={`rail__board ${state}`} key={board.id}
            onContextMenu={(event) => {
              event.preventDefault();
              setMenu({ id: board.id, x: event.clientX, y: event.clientY });
            }}>
            <button type="button" className={`rail__item rail__item--board${active ? " rail__item--active" : ""}`}
              aria-current={active ? "page" : undefined} title={board.name} onClick={() => onOpen(board.id)}
              onPointerDown={(event) => startDrag(event, board.id)} onKeyDown={(event) => onKeyDown(event, board.id, index)}>
              {board.coverThumbPath ? (
                <img className="rail__cover" src={thumbUrl({ thumbPath: board.coverThumbPath })} alt="" loading="lazy" draggable={false} />
              ) : (
                <span className="rail__cover rail__cover--empty"><Icon name="folder" size={14} /></span>
              )}
              <span className="rail__name">{board.name}</span>
              <span className="rail__count">{board.itemCount.toLocaleString()}</span>
            </button>
            <button type="button" className="iconButton rail__boardMenu" aria-label={`Options for ${board.name}`}
              title="Board options" aria-haspopup="menu" onClick={(event) => {
                const box = event.currentTarget.getBoundingClientRect();
                setMenu({ id: board.id, x: box.left, y: box.bottom + 4 });
              }}>
              <Icon name="more" size={16} />
            </button>
          </div>
        );
      })}
      {menu && menuBoard && (
        <ContextMenu key={`${menu.id}:${menu.x}:${menu.y}`} label={`Options for ${menuBoard.name}`} x={menu.x} y={menu.y} onClose={() => setMenu(null)}>
          <button type="button" role="menuitem" className="popover__option" onClick={() => { setMenu(null); onRename(menuBoard); }}>
            <Icon name="edit" size={16} /> Rename board
          </button>
          <button type="button" role="menuitem" className="popover__option" disabled={menuIndex === 0}
            onClick={() => { setMenu(null); moveTo(menuBoard.id, menuIndex - 1); }}>
            <Icon name="up" size={16} /> Move up
          </button>
          <button type="button" role="menuitem" className="popover__option" disabled={menuIndex === boards.length - 1}
            onClick={() => { setMenu(null); moveTo(menuBoard.id, menuIndex + 2); }}>
            <Icon name="down" size={16} /> Move down
          </button>
          <div className="popover__divider" />
          <button type="button" role="menuitem" className="popover__option popover__option--danger"
            onClick={() => { setMenu(null); onDelete(menuBoard); }}>
            <Icon name="trash" size={16} /> Delete board…
          </button>
        </ContextMenu>
      )}
    </nav>
  );
}
