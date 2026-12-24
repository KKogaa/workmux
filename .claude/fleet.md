# Fleet config for workmux
## Layout
Single repo (fork of raine/workmux), base branch `main`. Pass `-R KKogaa/workmux` to `gh`.
## Verification
- Before pushing, run format, clippy and only the affected unit tests: `just format`,
  `just clippy`, then `cargo test --bin workmux <filter>`. CI runs the rest.
- `checkle run new-code-rules` fails on loops, nested loops and hardcoded limits the branch adds
  (`scripts/lint-new-code.ts`). A real exception takes a comment on the line or above it:
  `// lint-allow(unbounded-loop): <reason>`.

## Web panel screens
For a change to the web panel (`src/web/assets`), before the reviewer:
1. Run `bun scripts/web-shots.ts <out-dir> --only <part of a shot name>`, with `<out-dir>` outside the
   repo. It saves each shot as `<name>-phone.png` (390x844) and `<name>-desktop.png` (1280x800) from
   invented data. `--only quota` limits the run to the screen you changed; leave it out for all.
2. Open the PNGs and fix what looks wrong: overflow, repeated or cut-off text, too much text, hidden
   actions.
3. Recapture and look again.

It is a hand-run tool, not a test: keep it out of CI and checkle, and never commit the PNGs.

## Upstream merges
- This fork has no Python integration suite. When merging upstream, keep `tests/*.py`,
  `tests/test_workmux_add/`, `tests/test_workmux_remote/`, `tests/support/` and
  `tests/requirements.txt` deleted, along with `just itest`, ruff, pyright and their CI setup.
## Review checklist
- New behavior is covered by Rust unit tests.
- No integration tests. Don't ask for them.
