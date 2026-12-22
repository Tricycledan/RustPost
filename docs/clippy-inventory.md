# RustPost lint inventory

[Cargo.toml](../Cargo.toml) is the policy for every target. [The toolchain pin](../rust-toolchain.toml) selects Rust 1.100.1, Clippy 0.1.100 and rustfmt 1.11.0-stable. Run from the repository root.

```sh
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets
cargo clippy --locked --workspace --all-targets --all-features
cargo clippy --workspace --all-targets --all-features -- -D warnings -D clippy::all -D clippy::pedantic -D clippy::nursery -D clippy::cargo
cargo test --locked --workspace --all-features
RUSTDOCFLAGS='-D warnings' cargo doc --locked --workspace --all-features --no-deps
```

## Scope and enforcement

- The single package has no Cargo features. The audit checked both default and all features. CI uses the all-features command once per lint platform. Disabling defaults selects the same code.
- Cargo checks the library, its unit tests, the CLI, `terminal_regressions` and `backup_interruptions`. Automatic binary, benchmark and integration test discovery is off. The CLI has no unit harness. Library doctests and benchmarks are disabled. There are no additional test, example, benchmark, tool or build-script roots.
- [CI](../.github/workflows/ci.yml) and [release quality](../.github/workflows/release.yml) run formatting, Clippy and strict rustdoc on Linux x86_64. CI also lints the Windows console, signal, disk-space and PowerShell branches in the existing Windows x86_64 MSVC job. The native build/test matrix includes Linux x86_64 and ARM64 GNU, Intel and Apple silicon macOS, and Windows x86_64 MSVC. Only a Clippy run on the selected platform checks its active conditional code. The local audit used `aarch64-apple-darwin`.
- Rustc warnings and `clippy::all` are errors, including in tests. Unsafe code remains forbidden. The existing `unwrap_used`, `expect_used`, `panic`, `todo` and `unimplemented` denials remain. Unknown, renamed or removed lints and unfulfilled expectations fail the build. Clippy rejects item-level allowances and missing reasons. No project-owned `allow` attributes remain.
- The pin's `rustc -W help` and `clippy-driver -W help` describe the rules. We reviewed 145 pedantic, 52 nursery, 135 restriction and five Cargo lints. The manifest names 53 individual Clippy rules alongside `all`. They cover lossy conversions, string boundaries, error handling, state transitions, lock lifetimes, async work, unnecessary allocations, dependency declarations and test hygiene. Normal Clippy checks include locks and mutable borrows held across await.
- No nested manifests, workspace or target lint overrides, Cargo aliases, warning caps, CI `-A` flags or lint steps with tolerated failures were found. The platform dependency tables select crates, not lint settings. The shell entrypoint, container build and packaging scripts do not override lints. The separate [dependency advisory report](../.github/workflows/audit.yml) lets the scanner report findings and requires a valid report. Its result does not establish a clean advisory scan.

## Current exceptions

The additional local Clippy command above also checks pedantic, nursery and Cargo lints. CI uses the manifest policy. The source keeps the following expectations on individual items. An expectation that no longer fires fails the lint check.

| Lint | Scope | Reason |
| --- | --- | --- |
| `clippy::exit` | One child exit in each of the [account](../src/account/interruption_tests.rs) and [SQLite relocation](../src/runtime/layout/tests.rs) interruption tests | Skipping destructors simulates process loss. |
| `clippy::struct_excessive_bools` | `AccountSettings`, `PostSettings`, `MediaSettings` and `ParsedProfileUpdate` | Existing TOML switches and form checkboxes have independent values. |
| `clippy::struct_excessive_bools` | `AdminUserInvestigation`, `CurrentUser`, `PostView`, `ProfileRelationship` and `PostActions` | Account status, viewer actions and permissions can coexist. Combining them into mutually exclusive states would lose valid combinations. |

[clippy.toml](../clippy.toml) lists the 49 crate names for which the locked dependency graph requires multiple versions. The exception applies by name, including future versions of those crates. Other names still trigger `clippy::multiple_crate_versions` in the additional local check. Review the list with `cargo tree --locked --duplicates --target all` when updating dependencies and drop exceptions as the version ranges converge.

## Baseline and removal probes

The following sections describe the historical audit. Its counts, line numbers and exception removals refer to the revisions reviewed at that time.

At [dd14f58](https://github.com/csd113/RustPost/tree/dd14f589123e8eafd57fee48777961c0af68bd67), formatting, default Clippy and the previous CI command produced zero diagnostics on the local host. The old manifest denied five Clippy rules and forbade unsafe code. Other warnings failed only with the extra CI flags. The [previous inventory](https://github.com/csd113/RustPost/blob/dd14f589123e8eafd57fee48777961c0af68bd67/docs/clippy-inventory.md) records the earlier issue #47 work.

```sh
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets --message-format=json
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings -D clippy::all -D clippy::pedantic -D clippy::nursery -D clippy::cargo
```

For the removal probe, omit the two inner allowances and 22 outer expectations at that revision, keeping the original manifest. Compare diagnostics by lint, file, line, column and message across normal and unit-test builds. The additional restriction checks inform the manual review. The bin-only command checks whether the binary itself emits the dependency diagnostic.

```sh
cargo clippy --locked --workspace --all-targets --all-features --message-format=json -- \
    -W clippy::pedantic \
    -W clippy::nursery \
    -W clippy::cargo \
    -W clippy::allow_attributes \
    -W clippy::allow_attributes_without_reason \
    -W clippy::as_conversions \
    -W clippy::dbg_macro \
    -W clippy::exit \
    -W clippy::indexing_slicing \
    -W clippy::let_underscore_must_use \
    -W clippy::map_err_ignore \
    -W clippy::mem_forget \
    -W clippy::mixed_read_write_in_expression \
    -W clippy::panic_in_result_fn \
    -W clippy::string_slice \
    -W clippy::unreachable \
    -W clippy::unused_result_ok \
    -W clippy::wildcard_enum_match_arm \
    -W clippy::rest_pat_in_fully_bound_structs \
    -W clippy::suspicious_xor_used_as_pow \
    -W clippy::arithmetic_side_effects
cargo clippy --locked --bin rustpost-cli --no-deps --message-format=json -- -W clippy::multiple_crate_versions
```

The 28 lint/scope pairs below accounted for 359 distinct diagnostics under pedantic, nursery and Cargo. All 22 expectations fired. The binary allowance was stale. No lint names were renamed or removed on the pin. Line numbers refer to the baseline. Counts cover only the named lint at each scope.

### Removed inner allowances

| Scope | Lint | Hits | Original rationale and disposition |
| --- | --- | ---: | --- |
| `src/lib.rs:1`, library and unit tests | `missing_errors_doc` | 179 | A blanket error-section requirement covered unrelated APIs. Document meaningful failure contracts during API changes. |
| Same library root | `must_use_candidate` | 72 | Adding attributes mechanically changes callers' warnings. Select contracts deliberately. |
| Same library root | `missing_const_for_fn` | 27 | Converting constructors and helpers could commit public APIs to const evaluation. |
| Same library root | `multiple_crate_versions` | 49 | Transitive dependency families have incompatible ranges. The lockfile stays unchanged. |
| `src/bin/rustpost-cli.rs:1` | `multiple_crate_versions` | 0 | Duplicated the library allowance. No binary diagnostic in either probe. |

These four optional rules are outside the selected policy. Removing the attributes did not resolve the underlying suggestions or merge dependency versions.

### Removed outer expectations

Every entry below was in the library and its unit-test build. Counts in grouped rows are per item.

| Baseline file and item | Clippy lint | Hits | Reason and disposition |
| --- | --- | ---: | --- |
| `src/lib.rs:11`, `backup` | `semicolon_if_nothing_returned` | 2 | Previously excluded scheduler branches. Added both statement terminators in `src/backup/scheduler.rs`. |
| `src/server.rs:947`, `backups` | `needless_raw_string_hashes`, `unnecessary_join` | 1 each | Previously excluded renderer. Simplified the table literal and wrote escaped rows directly to the formatter in `src/server/backups.rs`. |
| `src/config.rs:517`, `default_settings_toml` | `too_many_lines` | 1 | Keep the complete settings template together. |
| `src/demo_seed.rs:265`, `create_posts` | `too_many_lines` | 1 | Fixture order fixes IDs and screenshot content. |
| `src/backup/create.rs:17`, `create_backup_inner` | `too_many_lines` | 1 | Preserve ordered archive assembly. |
| `src/portability/apply.rs:7`, `apply_import` | `too_many_lines` | 1 | All record families share the import transaction. |
| `src/portability/export.rs:206`, `load_export_snapshot` | `too_many_lines` | 1 | Read one coherent export snapshot. |
| `src/portability/extract.rs:87,496`, `extract_archive`, `validate_media_documents` | `too_many_lines` | 1 each | Ordered streaming validation and the two media-document passes share checks on IDs, paths, sizes and content. |
| `src/server/posting.rs:261`, `fill_post_create_form` | `too_many_lines` | 1 | CSRF validation must precede uploads and ownership transfer. |
| `src/social/posting.rs:112`, `insert_post_tx` | `too_many_lines` | 1 | Post, poll, idempotency, rate and notification writes commit together. |
| `src/config.rs:94,127,149`, `AccountSettings`, `PostSettings`, `MediaSettings` | `struct_excessive_bools` | 1 each | Serialized options have independent keys and types. |
| `src/admin.rs:404`, `AdminUserInvestigation` | `struct_excessive_bools` | 1 | User and moderation flags coexist. |
| `src/auth.rs:42`, `CurrentUser` | `struct_excessive_bools` | 1 | Session and persisted account flags coexist. |
| `src/server/settings.rs:32`, `ParsedProfileUpdate` | `struct_excessive_bools` | 1 | Checkbox values are independent. |
| `src/social.rs:21,264`, `PostView`, `ProfileRelationship` | `struct_excessive_bools` | 1 each | Viewer interactions and directional relationship states can overlap. |
| `src/social/actions.rs:20`, `PostActions` | `struct_excessive_bools` | 1 | Mirrors four independent post-creation switches. |
| `src/social.rs:358`, `relationships` | `similar_names` | 9 | Directional variable names match the SQL columns for follows, blocks and mutes. |
| `src/render/layout.rs:28`, `layout_with_context` | `option_if_let_else` | 1 | Keep the signed-in and guest branches in reading order. |

The policy does not impose function length, Boolean counts, name similarity or a preferred branching style. Those findings remain design choices. The backup changes resolved the four actual scheduler and renderer diagnostics.

### Selected rules and manual review

With the current manifest and the old unannotated source, run `cargo clippy --locked --workspace --all-targets --all-features --keep-going --message-format=json`. The baseline produced **22 reports, 13 distinct findings**. The library repeated nine diagnostics in its unit build. Five casts, six string slices and one unnecessary join were corrected. The test-only exit above is the remaining expectation.

Additional diagnostic probes informed the manual review. A blanket indexing rule flagged 160 sites, arithmetic 112, discarded must-use bindings 99, ignored error mappings 47, panics in result-returning functions 124 and wildcard enum arms 10. These include bounded byte buffers, infallible string formatting, closed response channels, privacy-preserving error mappings, test assertions and deliberate fallbacks for external types. None of these groups is a substitute for checking ownership and input bounds.

- Checked TOML spans, multipart sizes and field suffixes, history cursors, poll tokens and the Arti stream limit. Kept validation, authorization and upload ordering intact.
- Moved settings I/O, backup path checks, upload and archive creation, and CAPTCHA rendering off async workers. Settings values and revision come from the same bytes. A save holds the write guard through the file update and audit, including after a disconnect.
- Kept the short upload rename synchronous with guard transfer to avoid a detached rename racing cleanup. The database takes a non-waiting snapshot lock before queueing a job and drops the lease before notifying its receiver. Both orderings are covered by cancellation tests.
- Reviewed cancelled uploads, reservation rows, discarded originals, archive handoff, EOF and partial responses. A failed reference lookup preserves the media. Cleanup diagnostics use bounded, static messages.
- Reviewed FFmpeg timeout and pipe errors, child reaping, output tails and shutdown joins. The original process error remains the caller's error. No changes to codecs, arguments, database schema or Arti lifecycle.

## Rustfmt 2024 coverage

[rustfmt.toml](../rustfmt.toml) sets both the parser edition and style edition to 2024. There were no earlier root or nested formatter options, skips, exclusions or syntax exceptions. No tracked generated or vendored Rust files were found. Build products, generated dependency code and registry sources stay outside this inventory.

The explicit 2024 check on the baseline found **zero formatting drift**. Cargo's verbose file list matched all 128 tracked Rust files, including conditional modules, 126 files under `src` and two integration tests. This comparison checks formatting coverage separately from target-specific compilation.

```sh
cargo fmt --all -- --check --config style_edition=2024
cargo fmt --all -- --check --verbose --config style_edition=2024
git ls-files -z '*.rs' | xargs -0 rustfmt --edition 2024 --check --config style_edition=2024 --files-with-diff
```
