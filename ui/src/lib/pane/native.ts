// The system's file picker and files dropped from the file manager. Both
// come from the Tauri window. In a plain browser tab (the Vite page during
// development) there is no picker, and the import dialog takes pasted paths.

import type { UnlistenFn } from "@tauri-apps/api/event";

export function inWindow(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

/** What the decoder reads. */
export const AUDIO_EXTENSIONS = ["mp3", "wav", "flac", "ogg", "m4a"];

export async function pickAudioFiles(): Promise<string[] | null> {
  if (!inWindow()) return null;
  const { open } = await import("@tauri-apps/plugin-dialog");
  const chosen = await open({
    multiple: true,
    directory: false,
    title: "Add tracks",
    filters: [
      { name: "Audio", extensions: AUDIO_EXTENSIONS },
      { name: "All files", extensions: ["*"] },
    ],
  });
  if (chosen == null) return [];
  return Array.isArray(chosen) ? chosen : [chosen];
}

export async function pickFolder(start: string): Promise<string | null> {
  if (!inWindow()) return null;
  const { open } = await import("@tauri-apps/plugin-dialog");
  const chosen = await open({ directory: true, multiple: false, defaultPath: start, title: "Library folder" });
  return typeof chosen === "string" ? chosen : null;
}

export async function pickSavePath(name: string): Promise<string | null> {
  if (!inWindow()) {
    return window.prompt("Save the playlist to this file", `${name}.m3u8`);
  }
  const { save } = await import("@tauri-apps/plugin-dialog");
  return save({
    title: "Export playlist",
    defaultPath: `${name}.m3u8`,
    filters: [{ name: "Playlist", extensions: ["m3u8", "m3u"] }],
  });
}

/** Asks before the window closes while `playing`, because the music stops with it. */
export async function askBeforeClosing(playing: () => boolean): Promise<UnlistenFn | null> {
  if (!inWindow()) return null;
  const { getCurrentWindow } = await import("@tauri-apps/api/window");
  const { ask } = await import("@tauri-apps/plugin-dialog");
  return getCurrentWindow().onCloseRequested(async (event) => {
    if (!playing()) return;
    const close = await ask("A deck is playing. Closing the app stops the music.", {
      title: "Close the app?",
      kind: "warning",
      okLabel: "Close",
      cancelLabel: "Keep playing",
    });
    if (!close) event.preventDefault();
  });
}

/**
 * Files dropped on the window from the file manager, with the element they
 * landed on. The window reports physical pixels; the page works in CSS ones.
 */
export async function onFilesDropped(
  handle: (paths: string[], target: Element | null) => void,
  hover: (target: Element | null) => void,
): Promise<UnlistenFn | null> {
  if (!inWindow()) return null;
  const { getCurrentWebview } = await import("@tauri-apps/api/webview");
  return getCurrentWebview().onDragDropEvent((event) => {
    const payload = event.payload;
    const at = (position: { x: number; y: number }) =>
      document.elementFromPoint(position.x / window.devicePixelRatio, position.y / window.devicePixelRatio);
    if (payload.type === "drop") {
      hover(null);
      handle(payload.paths, at(payload.position));
    } else if (payload.type === "over" || payload.type === "enter") {
      hover(at(payload.position));
    } else {
      hover(null);
    }
  });
}
