# Meridian build and install tasks.
#
# `build` needs cargo; `install` only copies what is already in target/release,
# so the two can run as different users sharing this directory: build in the
# container, install on the host.
#
#   just build
#   sudo just install              (prefix /usr)
#   sudo just prefix=/usr/local install
#   sudo just uninstall

set shell := ["bash", "-euo", "pipefail", "-c"]

prefix := env("PREFIX", "/usr")
destdir := env("DESTDIR", "")
bindir := destdir + prefix + "/bin"
release := "target/release"
programs := "meridian"

default:
    @just --list

# Release build of every program.
build:
    cargo build --release --locked

# Debug build.
build-debug:
    cargo build

test:
    cargo test --workspace

# Lints: rustfmt, clippy.
check:
    cargo fmt --all --check
    cargo clippy --workspace --all-targets -- -D warnings

# Install the release build. Does not build: run `just build` first.
install:
    @for program in {{programs}}; do test -x {{release}}/$program || { echo "error: {{release}}/$program missing; run 'just build' first" >&2; exit 1; }; done
    for program in {{programs}}; do install -Dm755 {{release}}/$program {{bindir}}/$program; done
    @echo "installed to {{prefix}}"

uninstall:
    for program in {{programs}}; do rm -f {{bindir}}/$program; done
