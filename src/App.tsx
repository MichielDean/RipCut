import { useEffect, useState } from "react";
import { invoke, convertFileSrc } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { commands, events } from "./commands";
import SettingsPage from "./Settings";
import type { HistoryItem } from "./types";

/**
 * The Bezel: a pure view of the Rust-owned store state.
 * Lifecycle events (all driven in Rust):
 *   "view-updated"     → { store, items, selection } snapshot, one per mutation
 */
export interface StoreView {
  store: "history" | "favorites";
  items: HistoryItem[];
  selection: number;
  searching: boolean;
  query: string;
}

export interface PlatformStatus {
  platform: string;
  session?: string;
  shortcuts?: string;
  paste?: string;
}

export default function App() {
  const [view, setView] = useState<StoreView | null>(null);
  const [platform, setPlatform] = useState<PlatformStatus | null>(null);
  const [notice, setNotice] = useState<string | null>(null);

  if (getCurrentWebviewWindow().label === "settings") {
    return <SettingsPage />;
  }

  useEffect(() => {
    // Focused bezel (mac): the webview owns bezel keys while
    // focused. The frontend is a dumb transport: every recognized keypress
    // crosses the router core via one command, so the webview path and the
    // key-stream path stay identical by construction.
    const onKey = (e: KeyboardEvent) => {
      if (e.repeat) return;
      e.preventDefault();
      invoke(commands.bezelKey, {
        input: {
          key: e.key,
          ctrl: e.ctrlKey,
          meta: e.metaKey,
          alt: e.altKey,
        },
      }).catch(() => {});
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);


  useEffect(() => {
    // Rust owns bezel state; each mutation publishes a fresh snapshot on
    // "view-updated". One emit rule on one seam — no poll, no per-path
    // bookkeeping.
    const unlisteners: Array<() => void> = [];

    const wire = async () => {
      // Every rendered view reports itself back (render receipt for the
      // e2e ui-renders assertion). IPC failure is swallowed here the same
      // as everywhere: a broken chain then has NO receipts at all, which
      // is exactly the externally observable signature the drivers poll.
      const apply = (view: StoreView) => {
        setView(view);
        void invoke(commands.reportView, {
          store: view.store,
          items: view.items.length,
          selection: view.selection,
          searching: view.searching,
          query: view.query,
        })
          .then(() => undefined)
          .catch(() => {});
      };
      unlisteners.push(
        await listen<StoreView>(events.viewUpdated, (event) => {
          apply(event.payload);
        }),
      );

      const initial = await invoke<StoreView>(commands.getView);
      apply(initial);
      await invoke<PlatformStatus>(commands.platformStatus)
        .then(setPlatform)
        .catch(() => {});
      // one-shot store notice (corrupted/locked persistence): show, dismiss
      await invoke<string | null>(commands.encryptionNotice)
        .then((n) => n && setNotice(n))
        .catch(() => {});
    };
    wire();

    return () => {
      unlisteners.forEach((off) => off());
    };
  }, []);

  const tinted = view?.store === "favorites";
  const items = view?.items ?? [];
  const selected = items[view?.selection ?? 0];
  const counter = `${Math.min((view?.selection ?? 0) + 1, items.length)}/${items.length}`;

  return (
    <div className={tinted ? "bezel bezel-favorites" : "bezel"}>
      <div className="bezel-title">
        <span className="bezel-title-name">RipCut</span>
        <span className="bezel-title-store">
          {tinted ? "★ favorites" : "history"}
        </span>
        <span className="bezel-counter">{counter}</span>
        {platform?.platform === "linux" && (
          <span className="bezel-mode">
            {linuxModeLabel(platform)}
          </span>
        )}
      </div>
      {view?.searching ? (
        <div className="bezel-search">
          <span className="bezel-search-label">search</span>
          <span className="bezel-search-text">
            {view.query}
            <span className="bezel-cursor">▌</span>
          </span>
        </div>
      ) : null}
      {items.length === 0 ? (
        <div className="bezel-empty">
          {view?.searching
            ? "no matches"
            : "Copy something — it will show up here."}
        </div>
      ) : selected?.kind?.kind === "image" && selected.path ? (
        <div className="bezel-page bezel-image">
          <img src={convertFileSrc(selected.path)} alt="clipboard image"
               style={{ maxWidth: "100%", maxHeight: "160px" }} />
          <span className="bezel-image-size">
            {selected.kind.width}×{selected.kind.height}
          </span>
        </div>
      ) : (
        <div className="bezel-page">{selected?.content}</div>
      )}
      {notice ? <div className="bezel-notice" title={notice}>{notice}</div> : null}
    </div>
  );
}

/// Small mode line for the Linux bezel: the session and any degraded
/// capability, so a Wayland user can see at a glance what is working.
export function linuxModeLabel(platform: PlatformStatus): string {
  if (platform.shortcuts === "unavailable" && platform.paste === "unavailable") {
    return "no hotkeys · no paste (use the tray)";
  }
  if (platform.shortcuts === "unavailable") {
    return `no global hotkeys · paste ${platform.paste}`;
  }
  const parts: string[] = [];
  if (platform.session) parts.push(platform.session);
  if (platform.shortcuts) parts.push(platform.shortcuts);
  if (platform.paste) parts.push(platform.paste);
  return parts.join(" · ");
}
