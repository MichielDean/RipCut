# GLOSSARY

<!-- Implementation-free domain definitions only. No mechanics, no file names. -->

- **Take session** — the lifecycle of one dictation take, from its start to exactly one terminal stage. A newer take session always outlives an older one's visible effects: no older session's stage, dismissal, or error may appear after a newer one has begun.

- **Stage** — a point in the take session, of a closed set spanning the live and terminal phases. Exactly one stage is current for the session, and every stage change is observed by every consumer in order.

- **Bezel** — the popup overlay used to preview and pick one clipboard entry (walk/search view). Opening it on the main chord arms a pending paste; the single entry chosen in it is the only thing that pastes. Whether it holds keyboard focus is a per-platform input fact.

- **Chord** — a modifier combination (e.g. Ctrl+Shift) that, when released, triggers walk/search without opening the bezel. Every chord release must cause exactly one action; a press followed by another opening is not two actions. One carve-out: while a live dictation take is recording (the dictate role), a chord release consumes the pending paste silently instead of pasting, so a paste never interleaves with a take.

- **Role** — the fixed action a hotkey triggers: open the bezel on the main view, walk back one entry, walk forward, drive the dictation take (`dictate`: hold-to-talk or tap-toggle per the trigger-mode setting; the chord registers globally on every platform), or resend the last dictation (`resend`: re-pastes the dictation store's head through the dictation delivery path; its description is nullable — empty is the disabled state, and the role registers nothing). Roles are a closed set.

- **Key router** — the single dispatcher through which every key event and every role trigger passes. It decides whether a key is swallowed by the bezel or reaches the clipboard logic; no other part of the app dispatches keys.

- **Entry** — one clipboard capture held by a store (text, or an image). All store logic (dedupe, move-to-front, favorites) keys on the entry's content identity, never on its file.

- **Store pair** — the two fixed stores, history and favorites, between which the bezel walks. Exactly one is active; entries move between them but the pair is closed.

- **Image cache** — the on-disk PNG files backing image entries. A file exists only while at least one entry, in either store, references it.

- **Self-paste** — a clipboard change caused by this app's own paste. Capture ignores it, for a short window after the paste.

- **Clipping save** — writing the selected entry out as a dated clipping file on disk. Text clips become text files; image clips become copies of their PNG.

- **Paste-arm** — the armed state that permits exactly one paste. Armed is set when the bezel opens from the main chord and consumed by exactly one paste request; every paste trigger disarms it at the paste seam, so un-armed or already-fired requests are silently ignored.

- **Mutation** — one committed change to either store. Every store mutation is committed through one step: the entries it evicted are released against both stores' reference set, and the serialized state lands on disk. A caller never hand-runs release or persistence, and never hand-derives the image files an entry releases.

- **Persisted store** — the file on disk holding the entries of the store pair across launches. When the store cannot be read, it is **parked**: moved aside out of the load path so the app runs empty. A parked store locked away by a missing key restores automatically once the key returns; a corrupt parked store never restores on its own and must be rescued by hand. The user is told whenever their history is parked instead of loaded.

- **Settings** — the persisted user preferences (hotkeys, history limit, cancel key, exclusions, and similar). A change applies live: every consumer observes the new value on its next read, without a restart.

- **Window geometry** — the remembered size of a resizable window. It is a Settings value like any other: written as the user sizes the window, restored when the window next opens, and if what is stored cannot be honored, it is repaired to a valid size.

- **Hotkey** — the structured form of a configurable trigger description: its modifiers (a closed set: ctrl, cmd, shift, alt) plus its key. Descriptions are parsed once into the Hotkey; every consumer (chord-release policy, shortcut registration, compositor binding) reads the same parse.

- **Paste plan** — the one data description of a single paste: its fixed ordered steps and what got pasted, decided before any effect fires. The plan is the interface of the paste module; execution carries the steps out. Every paste request yields exactly one plan.

- **Paste address** — the app that actually holds keyboard focus when the paste fires. The plan is delivered into the paste address, whatever the app handed focus to — never a remembered guess.

- **Paste verdict** — the closed outcome of one paste plan: Pasted, NoSelection, WriteFailed, MissingAsset, PasteBackUnavailable. Each verdict carries its one consequence: an un-Pasted verdict never injects a paste, never promotes an entry, and tells the user what happened in place.
