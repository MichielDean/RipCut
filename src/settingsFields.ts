// One place owns each field's commit protocol — merge rule, wire tags, and
// the number field's blur commit — so the per-field choreography never
// spreads into the page's call sites.

export interface ExclusionRuleInput {
  pattern: string;
  process?: string | null;
}

// The loaded settings snapshot (what get_settings returns), snake_case on
// both sides so no field-by-field conversion runs between load and save.
export interface SettingsSnapshot {
  hotkey: string;
  hotkey_prev: string;
  hotkey_next: string;
  hotkey_dictate: string;
  hotkey_resend: string;
  history_limit: number;
  cancel_key: string;
  dictation_trigger_mode: string;
  pill_placement: string;
  start_minimized: boolean;
  move_pasted_to_top: boolean;
  dictation_endpoint: string;
  dictation_device: string;
  dictation_model: string;
  dictation_cleanup_endpoint: string;
  dictation_cleanup_model: string;
  dictation_cleanup_prompt: string;
  dictation_custom_names: string;
  dictation_custom_dictionary: string;
  dictation_keep_in_history: boolean;
  exclusions: ExclusionRuleInput[];
  window_size?: { width: number; height: number };
}

export interface Draft {
  hotkey: string;
  hotkey_prev: string;
  hotkey_next: string;
  hotkey_dictate: string;
  hotkey_resend: string;
  history_limit: number;
  cancel_key: string;
  dictation_trigger_mode: string;
  pill_placement: string;
  start_minimized: boolean;
  move_pasted_to_top: boolean;
  dictation_endpoint: string;
  dictation_device: string;
  dictation_model: string;
  dictation_cleanup_endpoint: string;
  dictation_cleanup_model: string;
  dictation_cleanup_prompt: string;
  dictation_custom_names: string;
  dictation_custom_dictionary: string;
  dictation_keep_in_history: boolean;
  exclusionsText: string;
}

// The value a field commits: every settings field's payload type.
export type FieldValue =
  | string
  | number
  | boolean
  | ExclusionRuleInput[]
  | { width: number; height: number };

// Field names of the backend FieldPatch enum (see FieldPatch in settings.rs);
// the wire shape of a patch is `{ field, value }`. One list, one type: the
// contract test pins this list to the Rust variants.
export const FIELD_PATCH_TAGS = [
  "hotkey",
  "hotkey_prev",
  "hotkey_next",
  "hotkey_dictate",
  "hotkey_resend",
  "dictation_trigger_mode",
  "pill_placement",
  "history_limit",
  "cancel_key",
  "start_minimized",
  "move_pasted_to_top",
  "dictation_endpoint",
  "dictation_device",
  "dictation_model",
  "dictation_cleanup_endpoint",
  "dictation_cleanup_model",
  "dictation_cleanup_prompt",
  "dictation_custom_names",
  "dictation_custom_dictionary",
  "dictation_keep_in_history",
  "exclusions",
  "window_size",
] as const;
export type FieldPatchTag = (typeof FIELD_PATCH_TAGS)[number];

// How one applied field lands in the draft, per field. Default by absence:
// the applied value becomes the field (the backend echoes nothing back that
// needs re-deriving). A named rule here exists because the field's applied
// outcome is not the sent value (cancel key normalizes, history depth is the
// backend's clamped number) or the draft is not the field's home (the
// exclusions editor keeps the text being edited; window geometry has no UI
// draft — the window itself is the live consumer).
type Merge = (updated: SettingsSnapshot) => Partial<Draft>;

const FIELD_MERGE: Partial<Record<FieldPatchTag, Merge>> = {
  exclusions: () => ({}),
  window_size: () => ({}),
  cancel_key: (updated) => ({ cancel_key: updated.cancel_key }),
  history_limit: (updated) => ({ history_limit: updated.history_limit }),
};

// The draft after one apply: the field's own merge rule, or a plain
// value-set for every field the rule table doesn't name.
export function mergeApplied(
  field: FieldPatchTag,
  value: FieldValue,
  updated: SettingsSnapshot,
): Partial<Draft> {
  const named = FIELD_MERGE[field];
  if (named) return named(updated);
  return { [field]: value } as unknown as Partial<Draft>;
}

// The number field's blur commit: the draft carries editing intermediates
// ("" and out-of-range keystrokes); a complete number is what commits, and
// anything unusable restores the last committed value without reaching the
// backend. The backend stays the sole range authority — its clamp is never
// mirrored here: a clamped apply without an error (a cleared field
// applying 0) leaves nothing to snap back from.
export function commitNumber(
  raw: string,
  committed: number,
): { draft: number; value: number | null } {
  // Number("") and Number(" ") are 0, so an empty edit restores here —
  // never reaching the backend, whose clamp would silently rewrite it.
  if (raw.trim() === "") return { draft: committed, value: null };
  const n = Number(raw);
  if (!Number.isFinite(n)) return { draft: committed, value: null };
  return { draft: n, value: n };
}
