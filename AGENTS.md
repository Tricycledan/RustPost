# Repository instructions

- Never use Playwright on any of Connor's projects. Do not install it, run it directly or through wrappers, add it as a dependency, download its browsers, or introduce its configs or fixtures. Use supported browser tools that do not use Playwright, or report that browser verification is unavailable.

## Repository work and cleanup

- Before editing, confirm the repository root, authorized branch, Git status, and
  applicable instructions. Preserve unrelated edits. Keep the diff focused and avoid
  unnecessary moves, regeneration, and lockfile churn. Keep disposable generated files
  out of commits. Use the authorized GitHub branch as the source of truth for published
  code. Create reference documents or task reports only on request.
- Use focused validation and follow the project's required coding, submission, and
  release checks. For documentation or instruction-only changes, check the diff and
  Markdown structure without Cargo compilation. Report checks run and explain any
  skipped checks.
- Prefer the canonical checkout. Create another clone, worktree, or output root only
  when the task needs it. Before a build, resolve Cargo's final `target-dir` and
  intermediate `build-dir` from configuration, command options, `CARGO_TARGET_DIR`, and
  `CARGO_BUILD_BUILD_DIR`. Use one explicit task-owned scratch root for both. Keep task
  outputs out of global Cargo home, shared directories, and user or editor data. Check
  free space before large builds and monitor growth during long runs.
- On success, failure, or cancellation, verify that processes using the outputs have
  stopped. Preserve named deliverables, original data, and uncommitted work. Run
  `cargo clean` with the matching configuration and environment only for verified
  task-owned, idle, unshared output directories. Preview ambiguous cleanup with
  `cargo clean --dry-run --verbose`. Resolve paths within the authorized scope and
  remove exact disposable bakes, logs, staging, and scratch. Avoid broad globs and
  arbitrary path traversal. Do not delete live or unique data, empty Trash, or keep
  backups or recovery indexes of generated output.
- Retire temporary checkouts through Git only when authorized. Preserve unique edits,
  refs, and stashes, and verify that active checkouts are independent of the
  object-store alternates being removed. Confirm the expected Git diff and report which
  resolved output roots were emptied or removed, or the exact blocker. Include measured
  volume free-space changes for substantial cleanup.
