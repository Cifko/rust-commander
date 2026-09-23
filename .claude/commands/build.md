---
description: Run the designer -> programmer -> reviewer -> tester pipeline on a spec
argument-hint: [path to spec, default SPEC.md]
---
Build the project described in `$ARGUMENTS` (use `SPEC.md` if empty) with the agent pipeline
defined in `.claude/agents/`. You are the orchestrator: delegate the work, do not do it yourself.

## Phase 1 - Design
1. Delegate to `designer` to produce `docs/DESIGN.md` from the spec.
2. Show me the design summary, open questions, and task list. **Stop and wait for my approval**
   (or corrections) before any code is written.

## Phase 2 - Implement, task by task
For each unchecked task in `docs/DESIGN.md`, in order:
1. `programmer` implements the task (pass the task ID).
2. `reviewer` reviews it. If `VERDICT: CHANGES_REQUESTED`, send the findings back to
   `programmer`, then review again.
3. Once approved, `tester` writes and runs tests. If `RESULT: FAIL`, send the failure report back
   to `programmer`, then re-run review and tests.
4. Limit: at most 3 fix rounds per task. If still failing, stop and ask me what to do.
5. When approved and passing, tick the task's checkbox in `docs/DESIGN.md` and commit
   (`T<id>: <description>`).

Agents do not share context; pass each one the task ID, the relevant findings, and point it
at `docs/DESIGN.md`.

## Phase 3 - Wrap up
Summarize what was built, what was skipped or deferred, and any open issues. Update `README.md`
with how to build, run, and test the project.
