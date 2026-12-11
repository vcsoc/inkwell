# inkwell&reg; Desktop Preview

A new Rust and Tauri 2 desktop application for Linux, macOS, and Windows. The previous Electron/Python project, tests, docs and release workflow are preserved in [`archive/`](archive/README.md). The preview is not a replacement for the installed Electron app yet.

## Install on Linux

```sh
cargo build --locked --release --manifest-path src-tauri/Cargo.toml
scripts/install-linux.sh src-tauri/target/release/inkwell-tauri
```

Open **inkwell&reg;** in the app launcher, or run `~/.local/bin/inkwellr`. It installs alongside Electron Inkwell and preserves the existing workspace and older installed releases.

## Open an existing workspace

The preview opens `~/.inkwell/inkwell.db`. Connected Outlook mail folders sync automatically. Supported message and calendar edits require the corresponding Outlook write grant and report provider failures rather than silently editing the cache. The preview can edit contacts and address history, save account-free plain-text drafts, and create and manage events and recurring series in the Personal calendar, including when a legacy Outlook calendar write target is configured. Personal events and per-event display colors are saved in the workspace. Supported, writable Outlook events can be edited directly; provider-owned or incompatible event types may remain read-only. It uses schema 22 from Inkwell 0.1.21 directly. If your workspace is elsewhere, set `INKWELL_DATA_DIR` to the folder containing `inkwell.db` before starting. There is no import, migration, change to `vault.key`, or new workspace creation. If you transfer a workspace to another computer, first quit the legacy app or take a consistent SQLite backup; do not copy a live database without its WAL.

With Rust stable and the [Tauri 2 system prerequisites](https://v2.tauri.app/start/prerequisites/) installed:

```sh
cargo run --locked --manifest-path src-tauri/Cargo.toml
```

The preview reads local and server folders, cached email, and calendar events. For cached HTML, the reader shows basic formatting without sender scripts, links, or styles and can switch to plain text. Remote HTTPS images are blocked by default; **Load remote content** and **Block remote content** save a reading preference for that email in this workspace. Loading images may tell the sender you opened the message. CID attachments and HTML downloads through the preview’s Outlook importer are not supported yet. It can create, edit, and delete local contacts. The mail list loads messages in batches as you scroll. In Calendar, drag across days in Month view to make an all-day range, or right-click a date or event for shortcuts. Daily, weekly, monthly, and yearly series support an interval, maximum occurrences, and optional end date. Edits and deletions apply to the whole series. Calendar export writes each scheduled occurrence as an individual event; reminders are not yet ported. Refresh re-reads the database. **Sync Outlook folders** (also available by double-clicking the wordmark) can expedite automatic background sync. It reuses or refreshes the existing Outlook grant from legacy Inkwell, without asking for additional scopes. If it stops early due to a provider error, revoked grant, or concurrent write, committed pages remain cached; a retry skips messages already cached. Existing local filing is preserved and messages with a known provider folder appear there as well. Account setup and full provider parity are not yet ported. Mail search supports folder scopes, literal text, and tags (`tag:work`, `tag:"Exact name"`, or `#work`). Advanced filters are not yet ported. Client data never enters a local HTTP server. CI checks this build on Linux, macOS, and Windows; macOS and Windows runtime and installer behavior still need platform testing.

## Theme Studio

The default uses the exact Waypoint Light dashboard colors. Open **Theme Studio** to start from Light, Dark, Follow System, or High Contrast, then customize colors, typography, spacing, and density. The sample preview uses no workspace data. Save stores the active theme and its library on this device; leaving the studio discards unsaved changes. YAML and JSON files contain appearance settings only. Export uses the desktop save dialog and does not overwrite an existing file.

## Cutover requirements

- Account setup and legacy Fernet credential compatibility; no re-encryption or destructive migrations without round-trip tests.
- IMAP and Microsoft Graph download sync, provider write queue, OAuth, transport tests, and restart/race tests. Connected mail edits must not become local-only.
- Composer, autosaved drafts, sending, attachments, provider HTML downloads, CID images, tags/rules, calendar editing/reminders, and remaining workspace tools.
- Installer and upgrade/rollback tests on all supported desktop platforms. Keep the legacy installation available and never let two clients independently run provider writes against the same workspace during migration.

See [`CHANGELOG.md`](CHANGELOG.md) for preview changes.
