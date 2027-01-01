# beet_esp scene-server workflows.
#
# The whole dev loop runs through the host `beet` CLI against this directory's
# `main.bsx` (discovered by walking up from the cwd). One verb per invocation:
#
#   beet build                                    # compile the Alvik firmware, --board names another
#   beet flash                                    # build + flash over USB, then monitor
#   beet monitor                                  # tail the firmware's RTT output
#   beet load examples/alvik/dance-routine.bsx   # push a `.bsx` scene to the device
#   beet run dance-routine                        # call a route the scene installed
#   beet dump                                     # print the device's current scene
#   beet clear                                    # despawn the scene + reset the hardware
#
# The firmware lifecycle verbs (build/flash/monitor) run `scripts/board.sh`; the
# scene verbs push over HTTP to the device
# named by `--url`. Requires a `beet` built with the
# scene-management + Command/ExchangeSequence capabilities (`just install-cli`).

# beet, beside this repository as every clone lays them out
beet_dir := justfile_directory() / ".." / "beet"
# The nightly `just fmt` runs `rustfmt.toml` (synced from beet) under and
# `just size` builds with, never the esp toolchain. Pinned to match `../beet` so
# both trees format identically; bump the two together, and keep sizes anew.
fmt-toolchain := 'nightly-2026-07-02'
# What builds the `beet` CLI: a shared machine queues its builds. A suite passes
# `cargo=cargo`, building in the turn it was given.
cargo := `command -v cargo-queue >/dev/null && echo cargo-queue || echo cargo`

# List recipes.
default:
    @just --list

# The scene-management capabilities (`SceneManagementPlugin`) register the
# scene-push commands, and `ExchangeSequence`/`Command` back the
# build/flash/monitor verbs `main.bsx` wires.
# Install the `beet` CLI through beet's own recipe; re-run after pulling beet changes.
install-cli:
    cd {{beet_dir}} && just install-cli

#     just beet --help
#     just beet dump
#
# The `beet` CLI over this directory's `main.bsx`, with no install step.
beet *args:
	#!/usr/bin/env bash
	set -euo pipefail
	# built in the beet checkout, since this directory's toolchain and
	# `.cargo/config.toml` target the esp32, then run here so it discovers this
	# entry and its `.env`
	(cd {{beet_dir}} && {{cargo}} build -p beet-cli)
	"${CARGO_TARGET_DIR:-{{beet_dir}}/target}/debug/beet" {{args}}

# Format this crate and its macros with the pinned nightly. Never `cargo fmt`.
fmt *args:
	#!/usr/bin/env bash
	set -euo pipefail
	# bare `cargo fmt` runs the esp toolchain's rustfmt, whichever build the last
	# espup install shipped, so the tree drifts from `../beet`'s formatting.
	rustup toolchain list | grep -q '^{{ fmt-toolchain }}' \
		|| rustup toolchain install {{ fmt-toolchain }} --profile minimal --component rustfmt
	# `-p`, not `--all`: `--all` also formats path dependencies, ie `../beet`.
	# `macros` is not a workspace member, so `-p` cannot name it.
	cargo +{{ fmt-toolchain }} fmt -p beet_esp {{ args }}
	cargo +{{ fmt-toolchain }} fmt --manifest-path macros/Cargo.toml {{ args }}

# Build the firmware with `features` on top of the defaults, ie
# `just firmware alvik,sockets`, the variant an example's `<RequireCfg/>` names.
firmware features="":
	. ./esp-env.sh && cargo build --release --features "{{ features }}"

# The tests that need no chip, the flash store's over a simulated flash among them.
test-host:
	. ./esp-env.sh && cargo test -p beet_esp --lib --target x86_64-unknown-linux-gnu -Zbuild-std=std,panic_abort --no-default-features --features flash_store --profile host

# How large a firmware is of Beet, its growth since the size last kept named by
# crate, and refused past the budget `main.bsx` gives it. Needs no esp toolchain:
# it links the `stand-in` for a Cortex-M. `--keep` keeps the size, ie
# `just size m5-stick-s3 --keep`.
size *args:
	rustup component list --toolchain {{ fmt-toolchain }} 2>/dev/null | grep -q '^rust-src (installed)' \
		|| rustup toolchain install {{ fmt-toolchain }} --profile minimal --component rust-src
	SIZE_TOOLCHAIN={{ fmt-toolchain }} scripts/firmware-size.py {{ args }}

# On-device unit tests (beet's own harness over semihosting).
test:
	. ./esp-env.sh && cargo test -p beet_esp --lib

# The M5StickS3's on-device tests.
test-m5-stick-s3:
	scripts/board.sh test m5-stick-s3

# The M5CoreS3's on-device tests.
test-m5-core-s3:
	scripts/board.sh test m5-core-s3

# What compiles without a board beside the boards' own firmware (`check-firmware`):
# the on-device tests, the firmware variants the example scenes need, each
# example still Rust under exactly its `required-features`, and the host-compiled
# scene types. Only the stick's tests are linked, a whole image taking minutes and
# its flash having the least room. So a variant that fails only as it links, or
# once a generic function is made for it, is found by building it. The checks are
# in the release profile, whose build scripts the firmwares use too, so nothing
# here compiles under `dev`'s debug assertions. Fails on the first error or warning.
check-all:
	#!/usr/bin/env bash
	set -euo pipefail
	. ./esp-env.sh
	gate() {
		echo "cargo $*"
		log=$(cargo "$@" 2>&1) || { echo "$log"; exit 1; }
		if grep -qE '^(warning|error)' <<<"$log"; then echo "$log"; exit 1; fi
	}
	gate check --release -p beet_esp --tests
	gate check --release -p beet_esp --tests --features alvik
	gate check --release -p beet_esp --tests --features box_client
	gate check --release -p beet_esp --tests --features proxy
	# the firmware variants the example scenes need
	gate check --release --features alvik
	gate check --release --features alvik,sockets
	gate check --release --features mdns,sockets
	# the examples that stay Rust
	gate check --release --no-default-features --features device,led --example led_scan
	gate check --release --no-default-features --features ble --example bluetooth-client
	gate check --release --no-default-features --features device,quickjs --example scripting_bench
	scripts/board.sh check-test m5-stick-s3
	scripts/board.sh check-test m5-core-s3
	# every capability on each board with room for them
	gate check --release --features m5_core_s3
	gate check -p beet_esp --target x86_64-unknown-linux-gnu -Zbuild-std=std,panic_abort --no-default-features --features led,alvik,router
	gate check -p beet_esp --target x86_64-unknown-linux-gnu -Zbuild-std=std,panic_abort --no-default-features --features flash_store
	gate check -p beet_esp --target x86_64-unknown-linux-gnu -Zbuild-std=std,panic_abort --no-default-features
	echo "PASS check-all"

# No crate patched in from beet_fork is set aside for the released one, as Cargo
# does with a warning alone wherever the lock moves past the patch's version.
check-patches:
	#!/usr/bin/env bash
	set -euo pipefail
	. ./esp-env.sh
	cargo metadata --format-version 1 > /dev/null
	if unused=$(grep -A2 -F '[[patch.unused]]' Cargo.lock); then
		printf 'patches no build uses, move each to the version the lock holds:\n%s\n' "$unused" >&2
		exit 1
	fi
	echo "PASS check-patches"

# `main.bsx` and what it instances load under the `beet` CLI that runs them, and
# every scene a host can compile does. All load on the board, in its `test`.
check-documents:
	just cargo=cargo beet check .

# Each board's release firmware, held to the app partition it is flashed into.
# Fails on the first error or warning.
check-firmware:
	#!/usr/bin/env bash
	set -euo pipefail
	scripts/board.sh check beet_esp alvik
	scripts/board.sh check beet_esp devkit
	scripts/board.sh check beet_esp m5-stick-s3
	scripts/board.sh check beet_esp m5-core-s3
	scripts/board.sh check proxy-box

# The full suite without a board, as beet's `test-all` is its own, run each
# night on main. The on-device `test` needs an ESP32-S3 attached.
test-all: check-patches check-documents test-host check-all check-firmware
