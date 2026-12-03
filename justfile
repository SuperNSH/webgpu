set shell := ["bash", "-euo", "pipefail", "-c"]

nsh := justfile_directory() / ".nsh-cli/bin/nsh"
export NSH_HOME := justfile_directory() / ".nsh-home"

default:
    @just --list

check:
    cargo fmt --all -- --check
    cargo clippy --workspace --all-targets -- -D warnings

test:
    cargo test --workspace

test-tsx app="examples/headless":
    mkdir -p "$NSH_HOME"
    cd {{ app }} && {{ nsh }} check
    cd {{ app }} && {{ nsh }} build 2>&1 | tee "$NSH_HOME/build.log"
    ! grep -i warn "$NSH_HOME/build.log" | grep -v 'without a doc comment'
    cd {{ app }} && {{ nsh }} test

cross target:
    cargo clippy -p nsh-webgpu --target {{ target }} {{ if target == "wasm32-unknown-unknown" { "" } else { "--all-targets" } }} -- -D warnings

fmt:
    cargo fmt --all

gates: check test test-tsx
