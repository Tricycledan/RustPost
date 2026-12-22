# Changelog

For installation, start with [Getting started](docs/getting-started.md). Entries below record changes for their own versions; use the [current guides](docs/README.md) for current behavior.

## v1.3.0 - Account recovery, privacy, and safer operations

### Accounts and posting

- Recover a forgotten password with an optional 12-word recovery phrase. Enable it in **Settings → Recovery phrase**, save the words or download them as a text file, then enter them on the reset page or load the saved file. Each phrase is shown only when created and works once. Resetting your password signs you out everywhere; losing both the password and phrase leaves no self-service recovery. Existing accounts keep their passwords and are not enrolled automatically.
- Read uploaded Markdown files in a styled, on-demand preview with a separate original download. The preview respects post access permissions and disallows raw HTML and remote images. Both post and draft attachment pickers accept Markdown without asking for an image description.
- Reply to, quote, repost, and like visible anonymous posts where instance settings permit those actions. Interaction settings now apply consistently to the interface and server, while preserving permitted undo.
- Post and draft forms report specific validation, quota, poll, and rate-limit problems while preserving entered content. Storage and database failures return general errors without exposing internal details. Oversized uploads return HTTP 413 and a full media queue returns HTTP 503.
- Retried submissions preserve existing posts or drafts instead of duplicating them or losing NSFW choices. Image descriptions stay with the corresponding unchanged files even if a rejected submission requires reselection or reordering. The NSFW control works without JavaScript.
- Overlong profile names and biographies show validation messages instead of server errors. The Register link is hidden when registration is closed.

### Privacy, moderation, and media

- Visitor IP addresses and identifying connection details are not written to request logs or persistent address-throttle records. Address-based rate limits use process memory only, and upgrades remove old address-throttle records from the live database. RustPost does not send visitor identifying connection data outside the operator's hosting setup and has no telemetry or automatic vendor update checks.
- New uploaded, imported, and derived media use opaque filenames. Owner-only media responses and access failures are not stored by caches. Original attachments can still contain embedded details; the composer explains why conversion is not a guarantee of metadata removal.
- Administrator post deletion remains final even when an author has already deleted the post and would otherwise be able to undo it. Administrators retain access to account archive imports during maintenance.
- Rate-limit scopes use their configured windows for admission and expiry, including a separate password-reset limit. Improved media-family validation, processing status, retry handling, and FFmpeg encoder/muxer checks make conversion failures easier to identify.

### Backups, storage, and reliability

- Automatic backup retention protects the configured newest minimum and prunes only additional eligible archives older than the configured age. A zero maximum age keeps all automatic backups, so monitor free space. Stale Backups forms cannot overwrite newer retention settings saved through Deep Settings; storage limits are written to the correct settings table.
- Improved offline restore and SQLite relocation handle interrupted moves, overlapping ownership, cross-root restores, and rollback failures without silently mixing database files. Account export protection lasts through the final download read.
- Committed media deletion cleanup is recorded durably and checks current ownership before replay, protecting live attachments. Backup snapshot leases are released before notifying callers; disk headroom checks refresh capacity without unnecessary media scans.
- Reorganized server startup, supervision, configuration, HTTP errors, admin routes, and rendering. Updated Arti and other Rust dependencies, switched Rustls TLS to its supported AWS-LC provider, strengthened Rustfmt 2024 and lint checks, and improved worker and onion-transfer shutdown handling. The Docker build no longer requires an obsolete vendored input, and CI checks the tracked build inputs.

### Upgrade notes

- Back up the complete site before upgrading. The current database uses schema 7, including the schema 6 media-cleanup queue and schema 7 recovery phrase verifiers. Older binaries cannot open the upgraded database; rollback requires a matching older binary and a compatible pre-upgrade full-site backup.
- Full-site backup and account archive formats remain version 1. Read the [upgrade guide](docs/software-updates.md), [backup and restore guide](docs/operator-guide.md#backup-and-restore), and [privacy notes](README.md#privacy-and-outbound-connections) before updating.

## v1.2.0 - Community tools and reliable operations

### Posting and conversations

- Save private drafts from any device you’re signed in to. Schedule them in UTC, cancel a schedule, or publish immediately. A saved schedule survives an app restart.
- Add image descriptions and preview attachments before posting. You can turn on a reminder for missing descriptions. Keep or remove attachments when editing a draft.
- Run a poll with one or several allowed choices and an optional closing time. Readers see totals and their own selection. The site operator can still access vote records.
- Switch between **Everyone** and **Following**. Browse older posts, bookmarks, and long conversations, or search by author, date, attachment type, and bookmarks.
- Undo your own post deletion during the site’s recovery window. Administrator removals are final.
- Get a confirmation when publishing succeeds. Retrying a submission does not create a duplicate post. Reply forms show who you are replying to and keep your text when you need to correct a field.
- Continue using an original attachment while the app processes it in the background. Check its progress or retry processing. YouTube previews no longer fail for the missing-referrer error addressed in this release.

### On phones and in account settings

- Find the most-used links on smaller screens and the rest under **More**. Removing a bookmark with the keyboard keeps your place.
- Switch between light and dark in the header. Your browser remembers the choice across pages and after sign-out, and can reuse the stylesheet as you move around the site.
- Retry sign-in or correct mismatched registration passwords without retyping your username. Existing passwords still work if an administrator raises the minimum for new passwords.
- See what was saved next to the account setting you changed. Review what blocking an account will do before confirming.

### Running and updating your site

- Create consistent full-site backups with a shorter pause for requests. Verify an archive and rehearse its database upgrade without replacing live data. Restore still runs with the server stopped.
- See upload usage and set limits by site or account. Free-space checks are separate from quotas and do not reserve disk space.
- Check whether RustPost is running and ready to serve through separate health endpoints. Bundled SQLite includes the fix for RUSTSEC-2026-0459.
- The dependency audit still reports two advisories in the Tor dependency tree. The [deployment guide](docs/deployment.md#security-and-dependency-review) explains what remains and where to find the current report.
- Before upgrading from v1.1.0, save a full-site backup. RustPost upgrades the database to schema 5 and keeps the full-site and personal account archive formats unchanged. Personal exports do not include drafts, polls or votes, or recently deleted posts. See [what to keep before upgrading](docs/community-tools.md#operator-controls-and-upgrade).

## v1.1.0 - Operations, safety, and easier setup

### Running and updating your site

- Add a live terminal console with six scrollable views: Overview, Tasks, Content, Logs, System, and Configuration. Plain/off modes, ASCII output, freshness indicators, and graceful shutdown controls support different terminals.
- Protect interactive administrator passwords with hidden entry and confirmation. Add bounded `--password-stdin` input for administrator creation and password resets.
- Rewrite the guides around download, first run, everyday use, and administration, with separate configuration/developer references and preserved screenshots and licensing.
- Replace automatic installation with a manual, read-only **Admin → Software updates** check that links to a newer published stable GitHub release. Installation remains a backup/stop/replace/start operation; remove the former updater service, IPC, signing/package tools, and deployment permissions.
- Prepare five versioned native CLI ZIPs for Linux x86_64/ARM64, Intel/Apple silicon Mac, and Windows x86_64, with a shared `SHA256SUMS.txt` and a draft GitHub release. ZIPs contain the executable, README, LICENSE, and CHANGELOG; native downloads do not bundle `ffmpeg` or the full online guides. The separate tagged container workflow remains available.

### Backups, requests, and account safety

- Publish backups atomically with streaming checksums, online SQLite snapshots, bounded archive validation, and safe retention. Restore requires the server to be stopped, validates staged content before installation, and preserves recovery data when rollback cannot complete.
- Keep session-bound CSRF tokens stable, validate origins/proxy metadata/cookies consistently, and delay multipart asset publication until validation succeeds.
- Charge account-import quota only after complete multipart CSRF validation, with an atomic quota check/record. Submissions rejected for missing or invalid form tokens no longer consume the account's import quota; staged uploads retain bounded streaming and cleanup guards.
- Require a CSRF-protected POST to prepare account deletion. GET/HEAD confirmation navigation cannot create or replace a deletion intent; the no-JavaScript warning/confirmation flow and final confirmation checks remain available.
- Bound media processing, uploads, password work, database queues, and Tor forwarding. Fix cancellation cleanup, make profile/onboarding updates atomic, and preserve access to original video downloads. Drain admitted HTTP requests on SIGTERM.

### Build and compatibility

- Upgrade the compiler/minimum supported Rust version to **1.99.1** and current dependencies, including **Arti 0.48.0**, retaining **rusqlite 0.40.2** for a single compatible SQLite linkage.
- Split large source files into subsystem modules and extract embedded assets. Remove the former broad application/Playwright suites and runners; retain the current terminal/CLI and focused CSRF route regressions.
- Simplify CI and issue forms, validate native builds/tests on all five platforms, and remove the unused systemd service example.
- Bump the package, lockfile entry, container version metadata, and current usage examples to **1.1.0**. CLI output, console display, update comparison/user agent, and backup manifests derive the app version from Cargo. Database schema **4**, account archive format **1**, and backup format **1** are unchanged.

### Known limits and upgrade notes

- Dependency Audit is report-only: success means a valid advisory report was produced, not that dependencies are free of advisories. Upstream **RUSTSEC-2023-0071** (`rsa 0.9.10`) and **RUSTSEC-2026-0387** (`crypto-bigint 0.5.5`) remain open, with maintenance warnings for transitive `bincode 2.0.1` and `paste 1.0.15`; inspect the current report before deployment.
- Keep a full-site backup before upgrading from v1.0.0. Browser/live restore and automatic installation are no longer available; use [offline restore](docs/operator-guide.md#restore-with-the-server-stopped) and [manual updates](docs/software-updates.md).
- RustPost remains a single-community service without federation. Search/reporting are basic, broader accessibility review is outstanding, and synchronous media conversion can delay uploads. Optional `ffmpeg` improves conversion/thumbnail support; original-format playback depends on the browser.
- Console/log retention is bounded and best effort. Counts can be stale or unavailable, filesystem calls have no hard deadline, and there is no hard whole-process shutdown deadline for stuck filesystem operations. Displayed onion status does not prove external Tor reachability; native interactive Windows and SSH/tmux behavior still need separate validation.

## v1.0.0 - First Release

- Published a Linux amd64/arm64 container image as `ghcr.io/csd113/rustpost:1.0.0` and `ghcr.io/csd113/rustpost:latest`, with persistent state under `/data` and bundled `ffmpeg`.

### Instance and social controls
- Protected accounts: users can require approval before someone follows them. Requests are pending until approved, never count as followers, can be rejected or cancelled, and are cleared by blocks.
- Instance announcements: administrators can publish, disable, or clear an announcement rendered next to the site name in the top bar.
- Maintenance mode: administrators can disable registration and post creation (including replies, edits, quotes, reposts, and account imports) while the site stays readable; administrators keep posting access to verify the instance, and the block policy is a single table-driven rule set.

### Account lifecycle
- Account export/import: versioned `.tar.gz` archives with posts, profile data, media bytes, media list, outgoing follows, and settings; imports are validated, staged, remapped, and protected by repeat-import tracking.
- Archive hardening: compressed upload/export and decompressed-content limits are independent and configurable, structural limits are enforced incrementally while streaming, media bytes must match their declared size/hash/type, and failed imports leave no partial state.
- Admin forced password reset: a flagged account is restricted to the password-change and logout flows until the password changes, including on existing sessions.
- Admin forced logout: every active session for one account can be revoked without affecting other accounts.
- Account deletion grace period: deletion requests store a deadline (default 30 days, configurable), can be cancelled, block publishing while pending, and are finalized idempotently from persisted state with a durable media-cleanup journal.
- Username changes and history: handles are validated and changed atomically, previous handles stay reserved, same-owner reclamation is allowed, and old profile URLs render a history or released-handle page instead of silently resolving to a different person.

### Database
- Schema version `4` adds account lifecycle columns, `follow_requests`, `username_history`, `instance_settings`, and `account_imports` with a forward migration from versions `1`–`3` and alpha adoption.

### Runtime and Dependency Baseline
- Raised the minimum supported Rust version to `1.91` and updated local, CI, and release-build documentation accordingly.
- Upgraded the embedded Arti and Tor crate family to `0.46.0`, including the onion-stream API migration from the earlier pre-release baseline.
- Updated direct dependencies to their latest compatible releases, including `base64 0.23`, `tower-http 0.7`, `infer 0.22`, and `ureq 3.4`.
- Kept `rusqlite` at `0.36` so Cargo resolves a single compatible `libsqlite3-sys` version with Arti `0.46.0`.

### Release Blockers Fixed
- Standardized the release artifact, install docs, CI, and operator commands on the single `rustpost-cli` binary.
- Bumped the crate version to `1.0.0` and refreshed `Cargo.lock`.
- Updated first-run command hints to use the canonical `rustpost-cli` binary.
- Removed the nonfunctional standalone `print-onion-address` command; active onion addresses are reported by the running service.
- Fixed login so existing stored passwords continue to work after an operator raises the configured minimum password length.
- Rejected unsafe profile website URL schemes server-side and stopped rendering unsafe legacy profile website values as links.
- Enforced configured per-post image and video attachment limits and raised the multipart body limit to cover valid configured media mixes.
- Hardened invalid upload cleanup with a cancellation-safe staged-file guard so rejected malformed, oversized, or staging-error uploads do not leave orphaned files under `tmp/uploads`.
- Fixed restored media path remapping for Windows paths so backups remain usable after restoring into a different data directory.
- Return a signed-out response when account finalization races settings page loading, instead of surfacing a server error.
- Corrected generated settings copy for username, display name, and bio limits from bytes to characters.

### Release Validation
- Added regression coverage for malformed and oversized rejected upload cleanup, guard-drop cleanup, and successful durable-media handoff.
- Completed a focused invalid-upload cleanup probe and three live disposable stress reruns across public browsing, auth, social, media, admin/diagnostics, and no-JS/Tor-like browser behavior with no pending staged uploads.
- Updated the ignored local Playwright release harness so it no longer configures the rejected `tor.display_onion_address`; synthetic local Tor-header assertions were removed while opt-in real-onion coverage remains.
- Documented the accepted v1.0.0 `cargo audit` exception for transitive Arti `rsa 0.9.10` / `RUSTSEC-2023-0071`, for which no fixed upgrade is currently available.
- Recorded unmaintained transitive Arti dependencies as upstream maintenance caveats rather than RustPost application vulnerabilities.
- Kept Playwright files and generated artifacts ignored and out of the repository.
- Audited the release build, clean temporary-runtime first-run flow, restart persistence, backup/restore behavior, runtime permissions, and operator documentation before tagging.

### Database Lineage
- Squashed the pre-release internal migration chain into a clean first-release SQLite schema baseline at database schema version `4`.
- Fresh databases are now initialized directly from the baseline instead of replaying alpha development migrations.
- Existing compatible alpha and release-candidate databases are migrated to schema version `4` without destructive changes or data loss.
- Incomplete, unknown, or structurally unsafe pre-release databases now fail closed with administrator guidance to back up/export/recreate/restore instead of attempting blind migration.
- Added stricter schema diagnostics for required tables, columns, indexes, and triggers so startup, backups, restores, and admin health can report incompatible or corrupt database structure clearly.
- `check` now reports database schema status without creating or migrating the database during diagnostics.
- Future post-release database changes should use normal forward migrations after baseline version `4`; released migration history must not be squashed or rewritten after the first public release.

## v0.1.6 - Pinned Profiles

### Profiles and Timelines
- Added profile timeline tabs for posts, replies, media, and liked posts.
- Added pinned profile posts with owner-only pin/unpin controls and automatic cleanup when a pinned post is deleted.
- Added a liked-posts visibility setting so users can make their likes private while still seeing their own likes.
- Preserved relationship and moderation visibility rules across profile tabs, pinned posts, private likes, blocked users, muted users, suspended accounts, and anonymous viewers.

### Posting and Composer
- Added server-enforced post editing during a configurable short edit window, with no-JS edit forms and edited markers on changed posts.
- Added live mention autocomplete to composer text areas backed by bounded `/mentions` suggestions.
- Greyed out composer submit buttons when text exceeds the configured character limit.

### Onboarding and Notifications
- Added first-run account onboarding for new users with profile setup, optional avatar upload, and follow suggestions.
- Grouped notifications by activity target, added grouped read/open handling, and improved empty-state rendering across feeds, lists, search, bookmarks, and notifications.

### Admin, Settings, and Operations
- Added `posts.post_edit_window_seconds` to settings and deep server settings, including validation from `0` to `300` seconds.
- Rebuilt backup archives around deterministic tar output plus `manifest.toml` with RustPost version, DB schema version, component paths, sizes, SHA-256 hashes, timestamps, and Tor-key inclusion state.
- Added full-site backup coverage for SQLite, settings, media variants, thumbnails/transcodes, assets, required runtime directories, and opt-in Tor onion-service keys.
- Added admin backup creation, admin-only archive downloads, restore-from-upload with confirmation, automatic backup settings, safe retention controls, and recent backup history/status.
- Added scheduled automatic backups, disabled by default, with settings.toml/admin configuration and retention that only prunes automatic archives.
- Hardened restore with staged extraction, manifest/hash verification, SQLite integrity and schema checks, hostile path rejection, pre-restore safety backups, rollback on install failure, operation locking, and strict restored Tor-key permissions.

### Privacy, Security, and UI Fixes
- Hardened mention suggestions so wildcard characters cannot broaden searches and unavailable or hidden users stay excluded.
- Hid private likes from profile likes tabs, notifications, and visible like counts except for the liker.
- Rejected non-image onboarding/profile-picture uploads before creating profile avatar state.
- Fixed the no-JS banner so it appears only when JavaScript is disabled.
- Restored the compact Tor onion address pill with a disclosure and copy control.

### Migrations and Compatibility
- Added migrations for onboarding completion state and liked-post visibility.
- Existing active users are marked as already onboarded, deleted users remain incomplete, and existing users keep public likes by default.
- Bumped the crate version to `0.1.6` and refreshed `Cargo.lock`.

## v0.1.5 - Safety, Media, and Link Previews

### Posts and Composer
- Added YouTube link previews for posts so shared video links render with richer inline context.
- Polished the post composer UI and tightened the shared shell sidebar spacing.
- Added a compact quote action icon while preserving the existing posting flow.
- Added a no-JS banner and progressive enhancement fallback behavior for interactive page controls.

### Media Safety and Storage
- Added NSFW media marking, blur-by-default rendering, per-user NSFW blur preferences, and admin controls for marking existing media posts.
- Added a migration and settings support for global NSFW blur defaults.
- Added duplicate media detection with canonical media reuse and cleanup so repeated uploads can share stored variants safely.
- Improved original upload handling so original and transcoded variants share stable basenames.

### Account and Admin Controls
- Added optional registration CAPTCHA support with single-use challenge validation.
- Exposed CAPTCHA and NSFW blur settings through deep admin settings.
- Expanded the admin users investigation panel with richer search and post-context tooling.

### Privacy, Networking, and Performance
- Added gzip compression for browser text responses while leaving media and binary uploads uncompressed.
- Added configurable Tor mirror display in the header and refined the Tor header into a compact status link.
- Kept the embedded Tor client alive through shared ownership for more reliable background onion service operation.

### Release Prep
- Bumped the crate version to `0.1.5` and refreshed `Cargo.lock`.
- Preserved the ignored Playwright artifact policy while removing tracked Playwright test artifacts from the branch.
- Fixed focused Clippy findings in the composer, CAPTCHA, media, and rendering paths.

## v0.1.4 - Layout Foundation

### Core UI Layout
- Rebuilt the shared page shell around a centered three-column layout for desktop with a stable primary reading column.
- Collapsed smaller screens to a single readable column with reachable navigation and no horizontal drift.
- Standardized feed, thread, profile, search, settings, form, and admin surfaces around shared card and column primitives.
- Added objective Playwright layout coverage for Chromium and WebKit across mobile, tablet, and desktop viewports.

### Navigation and Screenshots
- Added matching icons to the main navigation links, including home, following, search, notifications, bookmarks, profile, admin, login, register, and logout.
- Refreshed the README/changelog screenshots from the updated local demo layout.

| Home feed | Profile |
|---|---|
| ![RustPost home feed with centered layout and navigation icons](docs/screenshots/home-feed.png) | ![RustPost profile page with centered layout and navigation icons](docs/screenshots/profile.png) |

| Threaded replies | Media posts |
|---|---|
| ![RustPost post thread using the centered reading column](docs/screenshots/post-thread.png) | ![RustPost media post thread with updated card layout](docs/screenshots/media-posts.png) |

| Mobile layout |
|---|
| ![RustPost mobile feed with compact navigation icons](docs/screenshots/mobile.png) |

## v0.1.3 - Control Room

### Admin Control Room
- Added an admin deep server settings page for changing core site, post, account, and media limits from the web UI.
- Deep settings changes now show a confirmation step with friendly labels, old and new values, and explicit save/discard intents.
- Deep settings writes preserve unrelated settings file values and comments while validating the rewritten configuration before saving.
- Added coverage for valid deep settings updates, invalid submissions, preview/discard flows, and confirmation intent handling.

### Account Settings
- Expanded account settings into a fuller profile, privacy, and account controls area.
- Added persisted dark mode as a per-user setting.
- Added profile location support.
- Added muted users and muted words management, including timeline/search filtering for muted terms.
- Added password change support with current-password validation and confirmation matching.
- Moved blocked users, muted users, muted words, password changes, and delete-account access into the settings surface.

### Account Deletion
- Added a multi-step account deletion flow with CSRF protection, password confirmation, and a short-lived delete intent.
- Account deletion now removes the user profile, posts, sessions, social relationships, notifications, reports, likes, bookmarks, reposts, muted words, and owned media rows.
- Media file cleanup is constrained to known upload directories and rejects unsafe paths before database mutation.
- File cleanup failures after database scrub are logged without leaving account data behind.

### Timeline and UI
- Post timestamps render as non-linked text instead of extra self-links.
- Thread views continue to show timestamps while timeline cards stay compact.
- Account settings, deep settings, danger states, lists, and dark mode received matching layout and style updates.

### Release Prep and CI
- Bumped the crate version to `0.1.3` and refreshed `Cargo.lock`.
- Kept Playwright-related files ignored while preserving the ignored test-artifact policy.
- Fixed focused Clippy findings for stderr output and optional listener handling.
- Reduced upload handling complexity so strict Clippy passes without the old `too_many_lines` expectation.
- Made startup dashboard path assertions portable for Windows CI and cfg-gated Unix-only terminal helpers.

## v0.1.2

### Search
- Search now has a cleaner page layout and clearer result cards.
- It handles posts, usernames, mentions, and hashtags more consistently.
- Bad or unusual search input no longer sends people to an error page.
- Search results can be liked or opened without leaving the search flow.

### Profiles and Media
- Profile pictures now use thumbnails in compact places, which keeps feeds faster and cleaner.
- Full-size profile pages still show the original image.
- The database now tracks thumbnail paths for stored media.

### Admin
- The admin media jobs view is shorter and easier to read.
- It now shows the most useful job status details and recent failures at a glance.
- Admins can upload a custom favicon and reset back to the built-in one.

### Login and Registration
- Login now shows specific errors for missing accounts, wrong passwords, and unavailable accounts.
- Registration now shows a clear message when a username is already taken.

### Threads
- Thread pages no longer show an extra generic thread header.
- The root post no longer links back to itself, which makes navigation less confusing.
