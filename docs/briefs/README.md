# Worker briefs

One brief per phase or track. The lead agent writes them; workers follow them. These rules apply to **every** brief.

## Rules for every worker

**Loudnorm Live phases (L1–L8):** read `docs/02` to `docs/05` instead of the handoff (`00`). For Live they win wherever the two disagree. The batch app's rules in `00` §4.5 about what is out of scope don't apply.

1. **Read first:** your brief, `docs/00-agent-handoff.md` §2 and §5, and the build plan sections your brief names. If the brief and the handoff conflict, the handoff wins. Stop and report the conflict instead of guessing.
2. **Stay in scope.** Only touch the paths your brief lists. Do not change the frozen interfaces in build plan §3 without asking the lead. Nothing from handoff §4.5 (out of scope) goes in.
3. **Toolchain:** run `source ~/.cargo/env` first if `cargo` is not on `PATH`. Use `cargo nextest run` for tests. If a system package is missing and needs `sudo`, stop and report the exact package names. Do not try to install them.
4. **Git:**
   - Work on the branch your workspace was created with.
   - Commit in small logical steps. End each commit message with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`, or the matching line for your model.
   - Push, then open a **draft PR to `dev`** (the integration branch) with `gh pr create --draft`, with the PR body ending in `🤖 Generated with [Claude Code](https://claude.com/claude-code)`.
   - **Never merge, never push to `dev` or `master`, never force-push.** Base your branch on `dev`.
5. **`unsafe` code:** the workspace sets `unsafe_code = "warn"` and CI uses `-D warnings`. Every `unsafe` block, for example for process control, needs `#[expect(unsafe_code, reason = "...")]` plus a `// SAFETY:` comment, and must be kept as small as possible.
6. **New dependencies:** each one must pass `cargo deny`. Git dependencies are denied until the lead adds them to `deny.toml`'s `allow-git`. Ask in your report rather than editing that list yourself.
7. **Wait for CI in the foreground.** Use `gh pr checks <n> --watch` with a long timeout, and do not end your turn while CI is running. Background listeners cannot wake you once your turn ends, so an ended turn means nobody is watching.
8. **Done means the gate passes when you run it.** Run every gate command in your brief yourself before reporting.

## Report format (your final message)

```
GATE: PASS | FAIL
PR: <url>

Verified by running:
- <command> → <result, with counts/numbers>

Assumed (not verified):
- <thing> — <why it could not be run here>

Proposed decision-log entries:
- <decision> — <reason>

Open risks / follow-ups:
- ...
```

Keep "verified" and "assumed" honest and separate. The lead re-runs everything, and an independent reviewer checks your work.
