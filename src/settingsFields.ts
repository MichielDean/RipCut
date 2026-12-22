// One place owns each field's commit protocol: the merge rule of an applied
// patch into the draft, the wire tags, and the number field's blur commit.
// The page calls this module with a field and a value; the per-field choreo-
// graphy (which field of the response applies, which draft survives, when a
// number restores instead of commits) never spreads into the call sites.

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
  history_limit: number;
  cancel_key: string;
  start_minimized: boolean;
  move_pasted_to_top: boolean;
  exclusions: ExclusionRuleInput[];
  window_size?: { width: number; height: number };
}

export interface Draft {
  hotkey: string;
  hotkey_prev: string;
  hotkey_next: string;
  history_limit: number;
  cancel_key: string;
  start_minimized: boolean;
  move_pasted_to_top: boolean;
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
  "history_limit",
  "cancel_key",
  "start_minimized",
  "move_pasted_to_top",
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
// mirrored here, because two rule sets are what wiped history (#116): a
// cleared field applying 0 would clamp to 1 server-side with no error to
// snap back from. Restoring locally sends nothing.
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
