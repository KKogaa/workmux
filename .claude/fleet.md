# Fleet config for workmux
## Layout
Single repo (fork of raine/workmux), base branch `main`. Pass `-R KKogaa/workmux` to `gh`.
## Verification
- Before pushing, run format, clippy and only the affected unit tests: `just format`,
  `just clippy`, then `cargo test --bin workmux <filter>`. CI runs the rest.
- `checkle run new-code-rules` fails on loops, nested loops and hardcoded limits the branch adds
  (`scripts/lint-new-code.ts`). A real exception takes a comment on the line or above it:
  `// lint-allow(unbounded-loop): <reason>`.
## Upstream merges
- This fork has no Python integration suite. When merging upstream, keep `tests/*.py`,
  `tests/test_workmux_add/`, `tests/test_workmux_remote/`, `tests/support/` and
  `tests/requirements.txt` deleted, along with `just itest`, ruff, pyright and their CI setup.
## Review checklist
- New behavior is covered by Rust unit tests.
- No integration tests. Don't ask for them.
