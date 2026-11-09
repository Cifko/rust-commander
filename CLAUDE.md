# Project workflow

This project is built by a pipeline of role agents (see `.claude/agents/`):

| Agent         | Job                                               | Can edit code? |
|---------------|---------------------------------------------------|----------------|
| `designer`    | SPEC.md + reference artifacts -> docs/DESIGN.md   | No             |
| `ux-reviewer` | Proposes/reviews UI/UX against the reference       | No (docs/UX_REVIEW.md only) |
| `programmer`  | Implements one task at a time                     | Yes            |
| `reviewer`    | Reviews the diff against the design and spec      | No (read-only) |
| `tester`      | Writes/runs tests against acceptance criteria     | Tests only     |

Run it with `/build` (uses `SPEC.md`) or `/build path/to/spec.md`.

## Ground rules
- **Clean-room reimplementation.** We have the reference app's compiled binary only, no source.
  Agents work from SPEC.md and the artifacts (screenshots, notes, sample files) in `reference/` -
  never by decompiling, disassembling, or extracting the binary's code/assets. We are recreating
  observed *behavior*, not the binary. Do not copy its branding, icons, or exact UI pixel-for-pixel
  unless SPEC.md says fidelity requires it.
- `SPEC.md` is the source of truth for *what*; `docs/DESIGN.md` is the source of truth for *how*.
  Agents do not share memory, so anything they must agree on goes in those files.
- `reference/` (screenshots, notes, sample files) is **read-only** input. Never modify it, and
  never write build output inside it.
- One task at a time, in the order given in `docs/DESIGN.md`.
- Never mark a task done until it is reviewed (APPROVE) and tested (PASS).
- **UI/UX review.** `ux-reviewer` proposes candidate tasks in `docs/UX_REVIEW.md` for the designer
  (or the orchestrator) to merge into `docs/DESIGN.md`'s own task list - it never edits
  `docs/DESIGN.md` itself. Any task whose diff touches `src/ui/**` additionally needs
  `ux-reviewer`'s `VERDICT: APPROVE` before it's marked done, alongside (not instead of) the
  code reviewer's own review.

## Environment gotchas
- **Never run `find` via Bash in this environment.** This Windows checkout's Git Bash (MSYS)
  emulates `/proc` and `/dev` in a way that makes an unscoped `find` hang or crawl the whole
  filesystem instead of returning. Use the `Grep`/`Glob` tools for any file or content search
  instead - they don't have this problem. The same goes for `grep`/`cat`/`head`/`tail`/`sed`/`awk`
  invoked directly as shell commands: use the dedicated tools.
- **All testing and review must be headless.** This runs on the user's own machine, alongside
  their own work. Never launch the real app as a visible OS window for testing or review, never
  drive it with real OS-level mouse/keyboard automation (it can steal foreground focus and send
  keystrokes into whatever the user is actually doing), and never do a real desktop screen
  capture (`ddagrab`/`gdigrab`/similar) as a routine verification step. Use egui's own headless
  harness instead - `egui::Context::run` with synthetic `RawInput`, the same pattern the test
  suite already uses throughout (see any `headless UI` test for the pattern) - for both
  functional checks and pixel-level UX checks (widget rects/paint output are available from
  `ctx.run`'s return value without ever creating a visible window). Where an actual rendered
  image is useful, render offscreen (e.g. a headless GPU context, or a software rasterizer) to a
  PNG file under the scratchpad, never to a real screen. The one narrow exception is an
  investigation that is inherently about real OS/DWM-level window behavior (e.g. a startup
  show/hide flicker) that cannot be observed any other way - even then, ask the user for
  up-front, explicit permission before launching anything real or starting a screen capture,
  every time, not just once.

## Project conventions
- Language: **Rust** (stable toolchain, edition 2021 unless the design says otherwise).
- Layout: Cargo workspace if there is more than one crate; otherwise a single crate.
- Build: `cargo build`
- Test: `cargo test` (unit tests next to the code, integration tests in `tests/`)
- Lint: `cargo clippy --all-targets -- -D warnings`
- Format: `cargo fmt` (must be clean: `cargo fmt --check`)
- Errors: `anyhow` in binaries, `thiserror` in libraries; no `unwrap()`/`expect()` on fallible
  runtime paths outside tests. Avoid `unsafe` unless the design calls for it.
- Add dependencies sparingly and prefer well-maintained crates; note each new one in the report.
- A task is only "done" when build, tests, clippy and fmt all pass.
