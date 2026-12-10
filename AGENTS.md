# RipCut Repo Instructions

Tauri 2 desktop clipboard manager (Rust backend, React/TS frontend, Vite).

## Signing Key Handling

The updater signing key is the root of update trust for every installed app.
The authoritative private key lives in the `pass` store as
`ripcut/tauri-updater-signing-key`; its public counterpart stays at
`~/.config/ripcut/tauri-updater.key.pub` and is embedded in
`src-tauri/tauri.conf.json` under `plugins.updater.pubkey`. CI consumes the
key through the GitHub secrets `TAURI_SIGNING_PRIVATE_KEY` and
`TAURI_SIGNING_PRIVATE_KEY_PASSWORD`; re-provision them by streaming the
stored copy directly into `gh secret set`, e.g.
`pass show ripcut/tauri-updater-signing-key | gh secret set TAURI_SIGNING_PRIVATE_KEY -R MichielDean/RipCut`, keeping the secret password empty (`gh secret set --body ""`).

Always stream the key through a pipe straight into its destination so it
exists in the filesystem only at its two legitimate locations: the `pass`
store (GPG-encrypted) and the GitHub secrets service. A weekly automated
scan of `$HOME` and `/tmp` for the key's base64 prefix catches accidental
plaintext copies; investigate and `shred` any hit it reports.

## Releases

Release procedure (version bumps, tag flow, signing artifacts, update-feed
verification) lives in `.opencode/skills/ripcut-release/SKILL.md`. Load that
skill whenever cutting or fixing a release, bumping the app version, touching
the updater config, or debugging CI release failures.
