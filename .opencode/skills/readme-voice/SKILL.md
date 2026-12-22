---
description: README voice for RipCut. Use when writing, editing, or reviewing
  README.md here — trimming marketing filler, rewriting a section for a
  seasoned PM/marketing voice, or after any user-visible change.
---

# README voice — RipCut

Every README edit passes one rewrite: cut the filler, then verify.

## Cut filler first

Rewrite section by section, then prune sentence by sentence. Apply in order:

1. **Lead with the mechanic.** The tagline sells how the app feels, not the
   stack. Stack details stay on the second line.
2. **Benefit before mechanism.** State what the user gets ("Everything you
   copy lands in history. It survives restarts.") before how it happens.
3. **Instructions as instructions.** Install, keys, and settings sections are
   bare steps: verb + noun, parenthetical for the caveat a first-launcher hits.
   Delete every word that narrates the instruction instead of performing it.
4. **Compress explanations to their claim.** "A change that cannot persist is
   rejected before it goes live: the field snaps back and the error shows" →
   "Invalid values snap back and show the error." Keep every technical fact
   (platform names, versions, tool fallback order); drop only the words
   around them.
5. **No self-congratulation or hedging.** Sentences like "works exactly like
   always", "it is a setting like any other", or "resizable with a larger
   default size" describe nothing — replace with the claim they pad
   ("Paste normally. Nothing changes.", "Window size is remembered live.")

A sentence that only confirms something the reader already did, or explains
why an instruction is obvious, is filler — delete the whole sentence.

## Then verify

Every fact survives the cut. Check that the rewrite still names each platform,
each config surface (hotkeys, cancel key, exclusion rules, update path), and
each fallback behavior. A shorter README with a dropped fact is a defect, not
a draft. Then reread against the shipped change per the repo's
README-currency rule.
