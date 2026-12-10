export interface HistoryItem {
  content: string;
  kind?: { kind: "text" } | { kind: "image"; file: string; width: number; height: number };
  /** Absolute PNG path for image items (set by Rust; not persisted). */
  path?: string;
}
