# Rust project checks

set positional-arguments
set shell := ["bash", "-euo", "pipefail", "-c"]

# List available commands
default:
    @just --list

# Run project checks through checkle
check:
    checkle run all

# Run check and fail if there are uncommitted changes for CI
check-ci: check
    #!/usr/bin/env bash
    set -euo pipefail
    if ! git diff --quiet || ! git diff --cached --quiet; then
        echo "Error: check caused uncommitted changes"
        echo "Run 'just check' locally and commit the results"
        git diff --stat
        exit 1
    fi

# Install shims into the Git hooks directory
install-hooks:
    scripts/install-git-hook-shims

# Check Rust formatting through checkle
format: format-rust

# Check Rust formatting through checkle
format-rust:
    checkle run format-rust-check

# Check clippy through checkle
clippy:
    checkle run clippy

# Check the build through checkle
build:
    checkle --label build --mode cargo -- cargo build --all --message-format=json

# Install release binary globally from local source
install:
    cargo install --offline --path . --locked
    scripts/install-skills "${CARGO_INSTALL_ROOT:-${CARGO_HOME:-$HOME/.cargo}}/bin/workmux"

# Install release binary globally from GitHub Actions
install-ci:
    scripts/install-ci

# Install release binary globally from GitHub releases
install-release:
    #!/usr/bin/env bash
    set -euo pipefail
    install_root="${CARGO_INSTALL_ROOT:-${CARGO_HOME:-$HOME/.cargo}}"
    WORKMUX_INSTALL_DIR="$install_root/bin" bash scripts/install.sh

# Install debug binary globally via symlink
install-dev:
    cargo build && ln -sf $(pwd)/target/debug/workmux ~/.cargo/bin/workmux

# Build this tree on a Linux remote for `remotes.<name>.binary` (HANDLE: ~/src/HANDLE)
remote-dev-binary host handle="dev":
    scripts/remote-dev-binary "$1" "$2"

# Run unit tests through checkle
unit-tests:
    checkle run unit-tests

# Run the application
run *ARGS:
    cargo run -- "$@"

# Build and open the dashboard in a running CuaBot session
cua-dashboard session:
    scripts/cua-dashboard '{{session}}'

# Run unit tests through checkle
test: unit-tests

# Release a new patch version
release *ARGS:
    @just _release patch {{ARGS}}

# Internal release helper
_release bump *ARGS:
    @cargo-release --skip-publish {{bump}} {{ARGS}}
