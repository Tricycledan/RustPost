# Runtime data paths

Without options, RustPost uses `rustpost-data/` beside the executable. An absolute `--data-dir` selects that directory, and a relative one resolves from the command's working directory. Docker passes `--data-dir /data`. By default the settings file is `settings.toml` inside the data root. Use `--config /path/to/settings.toml` to select a file independently. A relative `--config` also resolves from the working directory. Changing the settings file alone does not move any runtime data.

| Path under the data root | Purpose |
| --- | --- |
| `db/rustpost.sqlite3` | SQLite database. Its `-wal` and `-shm` sidecars, when present, belong with it. |
| `uploads/originals/` | Original and fallback uploads, including files uploaded as WebM or WebP. |
| `uploads/images/`, `uploads/videos/` | Generated WebP images and WebM videos. |
| `uploads/thumbs/` | Generated WebP profile-picture thumbnails for compact avatars. No video posters are generated. |
| `tor/onion-service/state/` | Private Arti state and keystore for the onion service. |
| `tor/cache/` | Arti cache, separate from identity state. `tor.data_dir` changes the relative Tor root for both paths. |
| `assets/`, `logs/` | Instance assets such as the favicon, and operational logs. |
| `tmp/`, `tmp/uploads/` | Scratch space and upload staging. Keep upload staging and the upload directories on the same filesystem for renames that publish files. |
| `state/media-deletion/` | Legacy account media-deletion journals. Recovery also checks older journals directly under `tmp/`. |
| `settings.toml` and root coordination locks | Settings and per-instance process coordination. Do not remove a lock to bypass a live owner. |

Upload directories describe purpose, not an exclusive codec. The served prefixes remain `/uploads/originals/`, `/uploads/images/`, `/uploads/videos/`, and `/uploads/thumbs/`. Do not rename, split by codec, or restructure those directories or URLs. Tor state and the deletion journals are not served under those mounts.

## A new root versus moving an existing instance

Pointing RustPost at a new empty directory creates a separate instance. It does not carry over accounts, posts, files, settings, or the onion identity. Changing `tor.data_dir` or the onion service name does not copy the existing keys. Keep those values and private state intact to keep the same onion identity.

To move an existing instance without changing stored paths, keep the absolute data path visible to RustPost, for example by mounting a moved Docker volume at the same in-container `/data`. Stop RustPost and any other processes using that instance before moving its storage. Preserve directory roles, ownership and permissions, and account for an independently configured settings file. Do not move a live SQLite file or separate it from any accompanying sidecars.

Changing the absolute path of an existing instance needs an explicit migration that accounts for persisted media and journal paths. A raw directory copy and a new `--data-dir` are not enough. Use the supported [instance relocation guidance](operator-guide.md#backup-and-restore) for a different path and preserve the configured Tor state separately as appropriate. Verify settings, login, existing media, and the onion identity if used before returning the instance to service.

## Upgrading a legacy database

Stop all processes using the instance. Run `init` with the usual `--data-dir` and `--config` options, or start RustPost normally. Setup validates settings, takes exclusive ownership and moves `app.sqlite3` and any matching WAL and SHM into `db/`. The main file moves last. `check` inspects a disposable copy and leaves the layout alone. Complete the upgrade before verifying or restoring an archive.

After an interruption, leave `.rustpost-sqlite-relocation` and both layouts intact. Retry `init` with the same options. Setup resumes only if all recorded files match and the move order is unambiguous. If it refuses, keep RustPost stopped. Preserve both layouts, all sidecars and the record together before investigating. Recover one complete matching set from a known good source. Never combine sidecars from different databases, discard the WAL, or remove a record just to bypass a refusal.

## Media-deletion records and rollback

Schema 6 records each unreferenced file in `pending_media_cleanup` in the transaction that removes its last media row. Posts that can still be restored retain their attachments. Cleanup checks the live database, the managed path and the recorded file identity before unlinking. A new reference cancels the old intent. A missing file completes it.

Startup and periodic maintenance process up to 128 queued files per pass. Failed records retain their path, attempt count and last error. Automatic attempts stop at eight. Inspect the recorded error, ownership and file identity before resolving a retained record. A path alone is never permission to remove a file.

Older accounts may have journals in `state/media-deletion/` or directly in `tmp/`. Recovery checks both locations in place. It keeps malformed, unsafe or ambiguous records for review and preserves files belonging to a surviving owner or media row. A full-site restore discards archived cleanup intents in the staged database and disables automatic replay of those legacy journals at the destination. New deletions on the restored site use the SQLite queue normally.

To roll back, stop the instance and use a full-site backup from before the schema upgrade with its matching binary. Keep unresolved legacy journals separate from older binaries that could replay them without checking ownership.
