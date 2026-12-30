// Dragging rows and tree nodes inside the window.
//
// This is pointer events, not HTML drag and drop. The Tauri window takes the
// native drag on Windows so it can report files from the file manager, which
// leaves HTML drag events unreliable inside the page. Pointer events also let
// Ctrl change move into copy in the middle of a drag.
//
// The component that starts a drag passes the handlers of the pane: one that
// turns the element under the pointer into a drop target, and one that acts
// on the drop. Components read `drag` to draw the ghost and the drop marks.

import type { NodeView, Row, Source } from "./model";

export type DragPayload =
  /** `mounted` is a drag that starts in the playlist at the right. */
  | { kind: "rows"; source: Source; rows: Row[]; canMove: boolean; mounted?: boolean }
  | { kind: "node"; node: NodeView }
  | { kind: "pin"; node: NodeView };

export type DropTarget =
  | { kind: "list"; index: number }
  /** The playlist mounted at the right. */
  | { kind: "prepared"; index: number }
  | { kind: "node"; id: number; place: "into" | "before" | "after" }
  | { kind: "collection" }
  /** `refused` is a deck that plays with the load lock on. */
  | { kind: "deck"; deck: number; refused: boolean }
  /** A place in the pinned list: before the line at `index`, or the end. */
  | { kind: "pin"; index: number };

export type DragHandlers = {
  resolve: (payload: DragPayload, element: Element | null, x: number, y: number, copy: boolean) => DropTarget | null;
  drop: (payload: DragPayload, target: DropTarget, copy: boolean) => void;
};

export const drag = $state({
  active: false,
  payload: null as DragPayload | null,
  x: 0,
  y: 0,
  copy: false,
  target: null as DropTarget | null,
});

let swallowClick = false;

/** True once, right after a drag ended, so the row's click does not select. */
export function draggedJustNow(): boolean {
  const was = swallowClick;
  swallowClick = false;
  return was;
}

export function beginDrag(down: PointerEvent, payload: DragPayload, handlers: DragHandlers) {
  if (down.button !== 0) return;
  const startX = down.clientX;
  const startY = down.clientY;
  let started = false;

  const update = (x: number, y: number, copy: boolean) => {
    drag.x = x;
    drag.y = y;
    drag.copy = copy;
    drag.target = handlers.resolve(payload, document.elementFromPoint(x, y), x, y, copy);
  };

  const move = (event: PointerEvent) => {
    if (!started) {
      if (Math.hypot(event.clientX - startX, event.clientY - startY) < 5) return;
      started = true;
      drag.active = true;
      drag.payload = payload;
      document.body.classList.add("dragging");
      // A press that moved before the drag took over may have started a text selection.
      window.getSelection()?.removeAllRanges();
    }
    update(event.clientX, event.clientY, event.ctrlKey || event.metaKey);
  };

  const finish = () => {
    window.removeEventListener("pointermove", move);
    window.removeEventListener("pointerup", up);
    window.removeEventListener("keydown", key);
    window.removeEventListener("keyup", key);
    document.body.classList.remove("dragging");
    drag.active = false;
    drag.payload = null;
    drag.target = null;
  };

  const up = (event: PointerEvent) => {
    const target = drag.target;
    const copy = event.ctrlKey || event.metaKey;
    const was = started;
    finish();
    if (was) {
      swallowClick = true;
      setTimeout(() => (swallowClick = false), 0);
      if (target) handlers.drop(payload, target, copy);
    }
  };

  const key = (event: KeyboardEvent) => {
    if (!started) return;
    if (event.key === "Escape") {
      event.preventDefault();
      swallowClick = true;
      setTimeout(() => (swallowClick = false), 0);
      finish();
      return;
    }
    if (event.key === "Control" || event.key === "Meta") {
      update(drag.x, drag.y, event.type === "keydown");
    }
  };

  window.addEventListener("pointermove", move);
  window.addEventListener("pointerup", up);
  window.addEventListener("keydown", key);
  window.addEventListener("keyup", key);
}
