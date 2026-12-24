# Contributing to workmux

Thanks for your interest in contributing! This guide covers development setup,
testing, and the PR process.

## Before contributing

This is a small project maintained by one person. Reviewing and testing pull
requests often takes more time than implementing a feature from scratch. Please
don't be surprised if your PR is not accepted, even if the idea itself is good.
To avoid wasted effort, open an issue first to discuss your proposed change.

## Prerequisites

- Rust toolchain (stable)
- [Bun](https://bun.sh) (for the plugin and web UI unit tests)
- [just](https://github.com/casey/just) command runner
- [checkle](https://github.com/raine/checkle) to run the checks

## Development setup

```bash
# Clone and build
git clone https://github.com/raine/workmux.git
cd workmux
cargo build

# Install dev binary (symlinks to ~/.cargo/bin)
just install-dev
```

## Running tests

This fork has unit tests only: Rust tests, plus Bun tests in `tests/*.test.ts`.
Don't add integration tests. Test logic through functions, with a temporary Git
repository where needed and no real multiplexer. When merging upstream, keep its
Python integration suite deleted.

```bash
# Run Rust unit tests
just test
```

## Code quality

```bash
# Run formatting, lints and unit tests
just check

# Individual commands
just format      # Check Rust formatting
just clippy      # Lint Rust code
```

## Pull request guidelines

1. **Discuss first**: For large or complex changes, open an issue or discussion
   before starting work.

2. **Keep PRs focused**: One feature or fix per PR. Smaller PRs are easier to
   review.

3. **Run checks locally**: Before pushing, run `just format`, `just clippy` and
   the unit tests your change affects. GitHub Actions runs the rest.

4. **Multiple backends**: If your change affects multiplexer interaction, say
   in the PR which backends it touches. CI tests none of them against a real
   multiplexer.

5. **Update docs**: If adding features, update relevant documentation in `docs/`
   or `README.md`.
