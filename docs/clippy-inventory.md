# Clippy decisions for issue #47

This inventory covers the HTTP ownership refactor and the lint review on Rust 1.100.1. Spans refer to the source that contains the suppression, with narrower diagnostic sites noted where they matter. The `rustpost` library target and its unit-test build share `src/lib.rs`. The `rustpost-cli` binary and standalone integration targets have separate crate roots.

## FIX decisions

The router, profile route, settings page, and shared post-card renderer no longer need `too_many_lines`. The router still installs the same shared layers and state after merging the route groups. The import-specific body limit is still attached to its original method router.

`format_push_string` was removed at crate scope without a replacement. The notification header and the other reported appends write directly into existing buffers. For `needless_raw_string_hashes` the delimiter-only fixes leave SQL and HTML bytes unchanged. For `unnecessary_join` renderers either collect rendered cards into a `String` or write directly into one buffer when the mapping itself formats markup. The two remaining string diagnostics are in the excluded backup renderer.

## Retained crate-level allowances

| Target | Source span | Lint | Decision |
| --- | --- | --- | --- |
| `rustpost` library and unit tests | [src/lib.rs:1–6](../src/lib.rs#L1-L6) | `missing_const_for_fn` | The probe found 28 candidates across the library, including constructors, queries and private helpers. Avoid adding new public const guarantees and unrelated const-conversion churn here. |
| `rustpost` library and unit tests | [src/lib.rs:1–6](../src/lib.rs#L1-L6) | `missing_errors_doc` | Added targeted error documentation to the public validation functions. The probe still found 179 diagnostics across subsystems, including excluded backup/restore functions. A library-wide documentation pass is separate from this issue. |
| `rustpost` library and unit tests | [src/lib.rs:1–6](../src/lib.rs#L1-L6) | `must_use_candidate` | The probe found 72 function and method candidates. Blanket annotations would change downstream warning behavior. Keep the existing attribute policy for this maintenance change. |
| `rustpost` library and unit tests, and `rustpost-cli` binary | [src/lib.rs:1–6](../src/lib.rs#L1-L6), [src/bin/rustpost-cli.rs:1](../src/bin/rustpost-cli.rs#L1) | `multiple_crate_versions` | Dependency families do not converge on a single version. For example, the lockfile resolves [three rand versions](../Cargo.lock#L3311-L3340). No dependency change is needed here. |

## Retained expectations

The entries below are in the `rustpost` library and unit-test targets. Strict Clippy checks that each expectation is still fulfilled. The [server supervisor](../src/server/runtime.rs) and [onion forwarding worker](../src/server/runtime/listeners.rs) no longer require the original CLI length and argument exceptions.

| Source span | Expectation and rationale |
| --- | --- |
| [src/demo_seed.rs:265–268](../src/demo_seed.rs#L265-L268) | `too_many_lines` for ordered demo fixtures. |
| [src/config.rs:517–520](../src/config.rs#L517-L520) | `too_many_lines` for the generated settings template. |
| [src/portability/apply.rs:7–10](../src/portability/apply.rs#L7-L10) | `too_many_lines` for the account import transaction. |
| [src/portability/export.rs:206–209](../src/portability/export.rs#L206-L209) | `too_many_lines` for the account export snapshot. |
| [src/portability/extract.rs:87–90](../src/portability/extract.rs#L87-L90), [496–499](../src/portability/extract.rs#L496-L499) | `too_many_lines` for the ordered archive extraction and media validation passes. |
| [src/social/posting.rs:111–114](../src/social/posting.rs#L111-L114), [src/server/posting.rs:256–259](../src/server/posting.rs#L256-L259) | `too_many_lines` for the post transaction and ordered multipart parser. |
| [src/backup/create.rs:17–20](../src/backup/create.rs#L17-L20) | Existing `too_many_lines` expectation for backup creation, untouched and out of scope. |
| [src/server.rs:941–945](../src/server.rs#L941-L945) | `needless_raw_string_hashes` and `unnecessary_join` only for the excluded backup table renderer at [src/server/backups.rs:350–353](../src/server/backups.rs#L350-L353). |
| [src/lib.rs:11–14](../src/lib.rs#L11-L14) | `semicolon_if_nothing_returned` only on the excluded backup module for the scheduler branches at [src/backup/scheduler.rs:87–90](../src/backup/scheduler.rs#L87-L90). |
| [src/render/layout.rs:28–31](../src/render/layout.rs#L28-L31) | `option_if_let_else` for the full signed-in/guest navigation branch. The existing branch order reads more clearly than two closures. |
| [src/social.rs:356–359](../src/social.rs#L356-L359) | `similar_names` only in relationships. Directional names such as `follower_id` and `followed_id` deliberately match SQL column roles, as do the block and mute pairs. |
| [src/config.rs:94–97](../src/config.rs#L94-L97), [127–130](../src/config.rs#L127-L130), [149–152](../src/config.rs#L149-L152) | `struct_excessive_bools` for account, post and media settings. Independent serialized options keep their existing types and keys. |
| [src/admin.rs:406–409](../src/admin.rs#L406-L409), [src/auth.rs:42–45](../src/auth.rs#L42-L45), [src/server/settings.rs:32–35](../src/server/settings.rs#L32-L35), [src/social.rs:21–24](../src/social.rs#L21-L24), [264–267](../src/social.rs#L264-L267) | `struct_excessive_bools` for independent moderation, account, checkbox, viewer and relationship flags. A state enum would incorrectly imply that the flags are mutually exclusive. |

The library allowances for `cargo_common_metadata` and `unused_async` were removed after successful strict Clippy checks without them. The manifest metadata is sufficient on the pin, and [the liveness endpoint](../src/server/health.rs#L5-L7) stays an async Axum handler. `uninlined_format_args` needed one dashboard template call corrected and no retained exception.
