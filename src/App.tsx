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

/** macOS Accessibility first-run panel state, from ax_panel_status. */
export interface AxPanelStatus {
  trusted: boolean;
  translocated: boolean;
  in_applications: boolean;
}

const AX_POLL_MS = 2000;

export default function App() {
  const [view, setView] = useState<StoreView | null>(null);
  const [platform, setPlatform] = useState<PlatformStatus | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [ax, setAx] = useState<AxPanelStatus | null>(null);

  if (getCurrentWebviewWindow().label === "settings") {
    return <SettingsPage />;
  }

  useEffect(() => {
    // Focused bezel (mac): the webview owns bezel keys. Key presses cross
    // the router core via one command, so the webview path and the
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
    // "view-updated".
    const unlisteners: Array<() => void> = [];

    const wire = async () => {
      // Every rendered view reports itself back (render receipt for the
      // e2e ui-renders assertion). IPC failure is swallowed: a broken
      // chain then has NO receipts, the signature the e2e drivers poll.
      const apply = (view: StoreView) => {
        setView(view);
        void invoke(commands.reportView, {
          store: view.store,
          items: view.items.length,
          selection: view.selection,
          searching: view.searching,
          query: view.query,
          // Content receipt: a 16-char preview of the selected item, so
          // e2e can assert WHAT the frontend rendered, not just counts —
          // the store-count-vs-rendered-content divergence class (#0/0).
          front: view.items[view.selection]?.content.slice(0, 16) ?? "",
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

    // Accessibility first-run card: refresh once, then poll the real TCC
    // state — the grant can land any second. A transient IPC failure keeps
    // polling: a dead poll recreates the invisible untrusted-app trap the
    // card exists to prevent.
    let stopped = false;
    let axTimer: number | undefined;
    const refreshAx = () => {
      void invoke<AxPanelStatus>(commands.axPanelStatus)
        .then((s) => {
          if (stopped) return;
          setAx(s);
          if (s.trusted) {
            window.clearInterval(axTimer);
          }
        })
        .catch(() => {
          // transient IPC failure / older backend without the command:
          // keep polling, but never hold the card on an unreadable state
          setAx(null);
        });
    };
    void refreshAx();
    axTimer = window.setInterval(refreshAx, AX_POLL_MS);

    return () => {
      stopped = true;
      unlisteners.forEach((off) => off());
      window.clearInterval(axTimer);
    };
  }, []);

  const tinted = view?.store === "favorites";
  const items = view?.items ?? [];
  const selected = items[view?.selection ?? 0];
  const counter = `${Math.min((view?.selection ?? 0) + 1, items.length)}/${items.length}`;

  const showAxCard = ax !== null && ax.trusted === false;
  return (
    <div className={tinted ? "bezel bezel-favorites" : "bezel"}>
      {showAxCard ? (
        <AxCard
          ax={ax}
          onOpenPane={() => {
            void invoke(commands.axOpenPane).catch(() => {});
          }}
          onOpenInputPane={() => {
            void invoke(commands.axOpenInputPane).catch(() => {});
          }}
        />
      ) : (
        <>
          <BezelContent
            tinted={tinted}
            view={view}
            counter={counter}
            platformPlatform={platform?.platform}
            linuxLabel={platform?.platform === "linux" ? linuxModeLabel(platform) : undefined}
            selected={selected}
            notice={notice}
          />
        </>
      )}
    </div>
  );
}

/** Bezel body: title, page, notice — the normal (trusted) rendering. */
function BezelContent(props: {
  tinted: boolean | undefined;
  view: StoreView | null;
  counter: string;
  platformPlatform?: string;
  linuxLabel?: string;
  selected?: HistoryItem;
  notice: string | null;
}) {
  const items = props.view?.items ?? [];
  return (
    <>
      <div className="bezel-title">
        <span className="bezel-title-name">RipCut</span>
        <span className="bezel-title-store">
          {props.tinted ? "★ favorites" : "history"}
        </span>
        <span className="bezel-counter">{props.counter}</span>
        {props.linuxLabel && (
          <span className="bezel-mode">{props.linuxLabel}</span>
        )}
      </div>
      {props.view?.searching ? (
        <div className="bezel-search">
          <span className="bezel-search-label">search</span>
          <span className="bezel-search-text">
            {props.view.query}
            <span className="bezel-cursor">▌</span>
          </span>
        </div>
      ) : null}
      {items.length === 0 ? (
        <div className="bezel-empty">
          {props.view?.searching
            ? "no matches"
            : "Copy something — it will show up here."}
        </div>
      ) : props.selected?.kind?.kind === "image" && props.selected.path ? (
        <div className="bezel-page bezel-image">
          <img src={convertFileSrc(props.selected.path)} alt="clipboard image"
               style={{ maxWidth: "100%", maxHeight: "160px" }} />
          <span className="bezel-image-size">
            {props.selected.kind.width}×{props.selected.kind.height}
          </span>
        </div>
      ) : (
        <div className="bezel-page">{props.selected?.content}</div>
      )}
      {props.notice ? (
        <div className="bezel-notice" title={props.notice}>{props.notice}</div>
      ) : null}
    </>
  );
}

/**
 * First-run macOS permissions card. There is no programmatic prompt —
 * the card deep-links straight to the two System Settings panes the user
 * must add RipCut to (Accessibility for sending the paste, Input
 * Monitoring for hearing the chord), and it says so plain when the app
 * is running from a path whose grant cannot stick.
 */
export function AxCard(props: {
  ax: AxPanelStatus;
  onOpenPane: () => void;
  onOpenInputPane: () => void;
}) {
  const misplaced =
    props.ax.translocated || !props.ax.in_applications;
  return (
    <div className="bezel-axcard" data-testid="ax-card">
      <div className="bezel-axcard-title">One permission needed</div>
      <p className="bezel-axcard-text">
        RipCut needs two macOS permissions to paste on your behalf. Add
        RipCut in <strong>Accessibility</strong> (sends the paste) and
        <strong> Input Monitoring</strong> (hears the chord):
      </p>
      {misplaced ? (
        <p className="bezel-axcard-warn">
          RipCut is not running from /Applications, so a grant will not stick.
          Move the app to /Applications and relaunch, then add RipCut in the
          panes.
        </p>
      ) : null}
      <div className="bezel-axcard-actions">
        <button className="bezel-axcard-btn" onClick={props.onOpenPane}>
          Accessibility pane
        </button>
        <button className="bezel-axcard-btn bezel-axcard-secondary"
                onClick={props.onOpenInputPane}>
          Input Monitoring pane
        </button>
      </div>
      <p className="bezel-axcard-hint">
        RipCut missing from a list? Enable the permission anyway, or run
        <code> tccutil reset Accessibility app.ripcut.desktop</code> and
        <code> tccutil reset ListenEvent app.ripcut.desktop</code> in
        Terminal, relaunch, then open the panes.
      </p>
    </div>
  );
}

/// The settings-page dictation note for the session's real trigger
/// surface (#202): a Wayland fallback session gets one honest line where
/// users configure the dictation key, so the first-run config flow never
/// promises a hotkey the session cannot carry.
export function linuxDictationNote(platform: PlatformStatus): string {
  if (
    platform.platform === "linux" &&
    platform.session === "wayland" &&
    platform.shortcuts === "unavailable"
  ) {
    return "Wayland session without global shortcuts: dictate from the tray menu (RipCut ▸ Dictate), stop on the pill.";
  }
  return "";
}

/// Small mode line for the Linux bezel: the session and the honest
/// capability facts (#202). A Wayland session without global shortcuts
/// never claims a hotkey: dictation is tray/pill-button only there.
export function linuxModeLabel(platform: PlatformStatus): string {
  const parts: string[] = [];
  if (platform.session) parts.push(platform.session);
  if (platform.shortcuts === "unavailable") {
    parts.push("no global hotkeys");
    if (platform.session === "wayland") parts.push("dictation: tray/pill button");
  } else if (platform.shortcuts) {
    parts.push(platform.shortcuts);
  }
  if (platform.paste) parts.push(`paste ${platform.paste}`);
  if (parts.length === 0) {
    return "no hotkeys · no paste (use the tray)";
  }
  return parts.join(" · ");
}
