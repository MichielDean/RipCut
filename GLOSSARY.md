# GLOSSARY

<!-- Implementation-free domain definitions only. No mechanics, no file names. -->

- **Bezel** — the focused popup overlay used to preview and pick one clipboard entry (walk/search view). Opening it on the main chord arms a pending paste; the single entry chosen in it is the only thing that pastes.

- **Chord** — a modifier combination (e.g. Ctrl+Shift) that, when released, triggers walk/search without opening the bezel. Every chord release must cause exactly one action; a press followed by another opening is not two actions.

- **Role** — the fixed action a hotkey triggers: open the bezel on the main view, walk back one entry, or walk forward. Roles are a closed set.

- **Key router** — the single dispatcher through which every key event and every role trigger passes. It decides whether a key is swallowed by the bezel or reaches the clipboard logic; no other part of the app dispatches keys.

- **Paste-arm** — the armed state that permits exactly one paste. Armed is set when the bezel opens from the main chord and consumed by exactly one paste request; every paste trigger disarms it at the paste seam, so un-armed or already-fired requests are silently ignored.
