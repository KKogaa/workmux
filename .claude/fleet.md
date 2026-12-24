# Fleet config for workmux
## Layout
Single repo (fork of raine/workmux), base branch `main`. Pass `-R KKogaa/workmux` to `gh`.
## Verification
- Before pushing, run `just check` only (format, clippy, Rust and Bun unit tests, ruff, pyright).
- Fast checks: `cargo test --bin workmux <filter>`.
- Never run `just itest`, `just test <args>` or pytest here, not even one file, and don't set
  `WORKMUX_ALLOW_ITEST`. GitHub CI runs the integration tests.
## Review checklist
- New behavior is covered by Rust unit tests.
- No new Python integration tests for fork features.
- Don't ask the author to run integration tests locally.
