# Changelog

## 0.2.18

- Compact account switcher, configurable IMAP or POP3 inboxes and optional authenticated SMTP sending over TLS. Removed password length restrictions.

## 0.2.17

- Open Settings on About, with the installed version, developer credit and GitHub profile.

## 0.2.16

- Switch between the existing workspace and multiple read-only Gmail inboxes with encrypted app passwords.

## 0.2.15

- Put Overview first with Dashboard and Assistant tabs, selectable Inbox or Assistant startup, and unread and date filters for classified mail.
- Add compact rule actions and live progress for manual runs.

## 0.2.14

- Rename the Inkwell Assistant Model tab to Settings.

## 0.2.13

- Keep Outlook delta sync moving through read-only change records and incomplete drafts. Apply read-state updates atomically with the checkpoint, preserving outstanding provider actions.

## 0.2.12

- Highlight Outlook Junk messages and restore them from the row, menu or bulk selection to Inbox or a matching filing destination.

## 0.2.11

- Widen the Assistant reader drawer and free up board space by placing analysis controls inline with the toolbar, with progress directly underneath.

## 0.2.10

- Drag Assistant cards between categories or right-click to change category. Align board actions with the date and remove the right and bottom card borders.

## 0.2.9

- Automatically suggest locations and presets while typing. Accept latitude and longitude in Location, show a copyable coordinate label and zoom the map with the mouse wheel.
- Flatten the calendar editor with soft focus outlines.

## 0.2.8

- Add start/end hour and minute menus, monthly date and ordinal weekday repeats, and a wider event editor.
- Add customizable location presets, optional Photon search and autocomplete, and an interactive OpenStreetMap picker with address and coordinate fallback.

## 0.2.7

- Add a local Admin dashboard with worker and thread activity, rule statistics, mailbox volume and sync graphs.
- Run saved Outlook rules on existing cached messages from Settings or a folder context menu, optionally including subfolders.
- Add colored collapsible mail groups, a search filter popover, and a live 24-hour clock.

## 0.2.6

- Correct Assistant categories per message or remember a category for future mail from that sender.
- Toggle a five-column Assistant board, with a drawer or popup reader selected in Settings.

## 0.2.5

- Stream Inbox classifications as each result is saved. Show model preparation, elapsed time and progress without waiting for a four-message batch.
- Add editable classification prompts and group conditions with a reset option. Offer the Laya English encoder alongside Qwen for on-device sorting.

## 0.2.4

- Show a persistent Unsubscribed badge beside the date on messages from confirmed sender addresses. Highlight messages received after confirmation in amber.

## 0.2.3

- Add Inkwell Assistant above All Folders, with local Inbox classification, color-coded groups sorted newest first, and an integrated message reader.
- Move unsubscribe activity, controls and model setup to the Assistant page. Keep a shortcut in Settings > Plugins.
- Limit the expanded workspace search field to 560 pixels.

## 0.2.2

- Create an editable sender rule directly from a message menu.
- Select entire grouped conversations, including collapsed and paginated replies, and show the full count before bulk actions.

## 0.2.1

- Add an opt-in local Inkwell AI Assistant under Settings > Plugins. Verify or download Qwen3 4B, review selected newsletters, and monitor unsubscribe requests with private activity history and pause/stop controls.

## 0.2.0-alpha.26

- Add link previews with open and copy controls for formatted messages, keeping sender scripts and unapproved images blocked.
- Report deletion progress per message. Move the sidebar toggle to the panel edge and place appearance and email rules in Settings.
- Match the top bar to the wordmark background and group the reader controls on the left.

## 0.2.0-alpha.25

- Respect per-message image permission for newsletter table backgrounds and preserve bounded layout dimensions.
- Show today’s local time, add a junk shortcut on message rows, and persist sender or timeline grouping independently of subject threading.

## 0.2.0-alpha.24

- Keep the wordmark fixed when collapsing the sidebar; add instant folder tooltips, compact search and inset date clear buttons.
- Switch between individual messages and persistent subject threads, including replies and forwards.
- Mark all cached messages in a folder as read. Leave Outlook messages unread if a receipt was requested or the request status cannot be verified.

## 0.2.0-alpha.23

- Expand Move To and Copy To destinations as folder trees. Find all from sender searches cached mail by exact address across folders.
- Add Email rules to automate new Outlook Inbox mail during sync, with per-mailbox conditions, provider actions, and pending and failed status.

## 0.2.0-alpha.22

- Ctrl-click to toggle messages or Shift-click to select a range. Archive, delete, flag, mark read/unread, or mark Outlook messages as junk using the selection bar or right-click menu.

## 0.2.0-alpha.21

- Enlarge toolbar icons, slightly increase top-bar text, and add a separate clear button for each date filter.
- Keep email-format controls usable for long HTML newsletters and messages without an original HTML body.
- Add sender labels and quick pin, flag, favorite, attachment, and archive controls to message rows.

## 0.2.0-alpha.20

- Make Outlook formatted-message requests retry transient failures and use a compatible fallback while keeping the plain-text message available.
- Streamline the reader with compact link labels, sender names where available, a right-aligned timestamp, and copyable notices that dismiss after five seconds.
- Add Add to contacts to the message menu; use borderless colored toolbar icons, dock the footer beside the sidebar, and underline only the wordmark.

## 0.2.0-alpha.19

- Keep reader format and image controls visible; fetch missing formatted Outlook mail on demand and cache HTML during sync.
- Dock live Outlook and operation status in a permanent footer. Mark the previous message read when switching messages without waiting for the server.
- Add calendar visibility filters, calendar colors, and direct icon buttons for Month, Week, Day, and Agenda.

## 0.2.0-alpha.18

- Automatically sync Outlook mail folders in the background; Outlook folders show cached provider membership alongside existing local filing.
- Add meeting-link and credential copy controls, calendar previews and context actions, and per-event display colors. Default body text to 15 px.
- Support authorized Outlook message changes and conditional edits to supported Outlook events without a local-only fallback.

## 0.2.0-alpha.17

- Added an Unread Folders tree, persisted sidebar sizing, tighter sidebar padding, and message loading as you scroll.
- Added folder and message context menus and compact reader toolbar buttons. Unsupported connected-mail operations are explicitly disabled, not applied locally.
- Added selected Outlook folder backfill and links to cached mail already filed elsewhere.

## 0.2.0-alpha.16

- Restyled All Folders with a compact dark tree, account-first ordering, colored folder icons, and cached unread badges. Collapsed branches roll up unread messages from their subfolders.

## 0.2.0-alpha.15

- Organized mail folders in collapsible trees with double-click section headers and keyboard-accessible disclosure controls.
- Added compact toolbar icons with tooltips and a wordmark shortcut to run Outlook Inbox sync.
- Calendar dates support drag-to-create all-day ranges, week-spanning event bars, and context actions for creating, viewing, editing, and deleting events.
- Added a Personal calendar for local events alongside cached Outlook calendars, with daily, weekly, monthly, and yearly repeats, whole-series edits, and occurrence export. Connected events remain read-only in the preview.

## 0.2.0-alpha.14

- Added a formatted email view and a plain-text switch to the reader toolbar. Remote HTTPS images start blocked; load or block them for an individual email and Inkwell remembers the choice on reopening.

## 0.2.0-alpha.13

- Animated the gradient on the actual wordmark text while sync is active, with a subtle idle tint and reduced-motion support.
- Accepted Outlook Inbox continuations that use the well-known Inbox alias or equivalent encoding of the same folder ID.
- Added cached attachment indicators and iCalendar export of visible cached events. Export does not yet encode recurrence rules.

## 0.2.0-alpha.12

- Made the idle wordmark mostly neutral. Active sync brings out the gradient and shows an underline that clears when syncing stops.
- Kept all navigation destinations visible as a centered icon rail when the sidebar is collapsed, with hover names and accessible labels.

## 0.2.0-alpha.11

- Moved sync status to a dismissible workspace notification bar separate from the topbar and sidebar.
- Added topbar workspace search for cached mail, people, calendar entries, and folders, with mail-only scopes retained.
- Made toolbar controls compact and aligned. Added collapsible navigation and a larger, always-visible gradient wordmark with an active-sync underline.

## 0.2.0-alpha.10

- Outlook Inbox sync now refreshes expired access tokens on its background worker, using the existing grant and vault. A refresh cannot overwrite credentials changed by another client or recreate a disconnected account.

## 0.2.0-alpha.9

- Added a manual Outlook Inbox import that follows all server pages, without a total message or page cap. Each page is validated and committed independently without replacing cached messages or queued provider changes.
- Outlook network and SQLite work run on a background worker; the UI reports progress asynchronously and prevents overlapping imports. Request deadlines, response validation, and loop detection remain in place.
- The importer requires an unexpired account grant already cached by legacy Inkwell. It does not yet refresh credentials, reconcile remote changes or deletions, or sync other folders or providers.

## 0.2.0-alpha.8

- Expanded Calendar to the full workspace, with a continuous month grid and hour-aligned day and week views.
- Gave People fixed-size cards, bottom icon actions, and persistent contact photos with file picker and drag-and-drop support.
- Rebuilt saved-theme thumbnails as miniature inboxes with a sidebar, message list, reader, and palette swatches.
- Added a mail filter bar with unread and starred filters, an inclusive date range, and newest/oldest ordering.

## 0.2.0-alpha.7

- Added alphabetized People index cards and a vertical jump index.
- Added saved theme thumbnails and icon controls for applying and deleting themes.
- Expanded Calendar to month, week, day and agenda views with event titles and a Create event from email action.
- Added contact and sent-address suggestions to To, Cc and Bcc, faster autosave with save-on-close, draft deletion, and a text-editing context menu. On Linux, selection translation can use the legacy app's installed offline model and runtime.
- Provider calendar sync, invitations, sending and rich image composition are not part of this preview.

## 0.2.0-alpha.6

- Renamed the Rust desktop preview to inkwell with a circled R in its window title, wordmark, and launcher icon.
- Added a managed per-user Linux launcher and `inkwellr` command alongside the existing Electron installation.

## 0.2.0-alpha.5

- Added a month calendar with day agendas and create, edit, and delete for unlinked non-recurring events. Outlook calendar selection is respected; connected events are not edited by the preview.
- Added People search and the ability to start a draft addressed to a contact.
- Added reply and forward as plain-text drafts in the message reader. The preview still does not send mail.

## 0.2.0-alpha.4

- Added a plain-text local composer with autosave and support for reopening compatible drafts from the existing workspace.
- Draft saves use shared revisions and reject stale edits. Drafts with formatted content, attachments, or a provider identity are left for the legacy editor.
- Sending and provider sync remain unavailable in the preview.

## 0.2.0-alpha.3

- Added scoped mail search with Unicode-normalized tag queries, quoted tag names, hashtags, and Cc/Bcc matching.
- Added local contact creation, editing, and deletion in the existing workspace, with address history updates and stale-edit protection.
- Mail, provider sync state, and credentials remain read-only in the preview.

## 0.2.0-alpha.2

- Replaced the preview palette with the exact Waypoint light and dark dashboard tokens. Waypoint Light is the default; Dark and Follow System are also available.
- Added Theme Studio: live previews, color/contrast, typography and spacing controls, a persistent local theme library, and YAML/JSON file import/export.
- Added a Rust codec for the existing Fernet vault format, verified with synthetic legacy credentials. The preview does not open the vault or enable account operations.

## 0.2.0-alpha.1

- Archived the Electron/Python project without changing its stored workspace or user configuration.
- Added the first standalone Rust/Tauri desktop preview: read-only access to the existing SQLite schema, a local mail reader with folders and search, and calendar/contact views.
- No provider network calls, writes, vault access, or migrations in this preview.
