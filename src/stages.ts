/**
 * The take-stage vocabulary (the glossary's "stage"): one owner in TS,
 * pinned to the Rust `TakeStage` enum by the contract test. A rename or
 * a forgotten stage on either side turns red there instead of silently
 * degrading the pill or the panel's reload legs.
 */
export const STAGES = [
  "recording",
  "stopping",
  "delivered",
  "discarded",
  "cancelled",
  "unavailable",
  "error",
] as const;

/** The take's lifecycle stages as the backend's dictation-state stream
 * spells them. */
export type TakeStage = (typeof STAGES)[number];
