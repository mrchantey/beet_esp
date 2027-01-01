# beet_esp


ESP32-S3 embedded firmware for the [beet](https://github.com/mrchantey/beet)
project. `no_std` Rust on `esp-hal`.

Always begin a conversation with 'gday pete'.

## Context

This repository builds on Beet, which sits beside it at `../beet`. Before working here, read `../beet/AGENTS.md` whole and the descriptions of Beet's skills, `../beet/.agents/skills/*/SKILL.md`, and follow them, and every skill that applies, as if working in Beet, as Beet's own instructions build on the global ones. This file holds only what differs here, and wins where the two conflict.

## Configuration

Set at generation time — don't change without a reason.

- **Chip:** ESP32-S3 (Xtensa). Target: `xtensa-esp32s3-none-elf`.
- **Environment:** `no_std`, `esp-hal` 1.1.
- **Async:** embassy via `esp-rtos`.
- **Connectivity:** `esp-radio` — Wi-Fi + BLE (`trouble-host`), COEX enabled.
- **Heap:** `esp-alloc` (two heaps; the second adds RAM for Wi-Fi/BLE COEX).
- **Logging:** `log`/`tracing` over RTT. **Panic handler:** the crate's own RTT
  handler (`beet_esp` lib `#[panic_handler]`, which the on-device test build
  swaps for a semihosting-exit handler so a failed test reports rather than hangs).
- **Flash/debug:** `probe-rs` (S3 native USB JTAG, no external probe needed).
- **Tests:** beet's own on-hardware harness (`beet_core::testing` via the
  `testing_embedded` feature, registered with `linkme`), run with
  `cargo test -p beet_esp --lib`. See `src/device_test.rs`.

The exact generator options are recorded in a `generator parameters:` comment at
the top of `src/main.rs`.

## First-time machine bootstrap

A fresh machine has none of the toolchain. Verified from a clean state
2026-07-02. Every step is user-level (`~/.cargo`, `~/.rustup`) except the udev
rule, which is the one and only `sudo` step.

```shell
# 1. Xtensa Rust toolchain + ~/export-esp.sh (large download, ~1-2 GB). Pinned:
#    espup defaults to the newest non-prerelease build, below bevy's rust-version,
#    and 1.99.0.0 reorders `global_asm!` blocks, breaking esp-hal's `.rwtext` link.
cargo binstall -y espup && espup install --targets esp32s3 --toolchain-version 1.98.1.0

# 2. Flash/debug tooling (probe-rs, cargo-flash, cargo-embed)
cargo binstall -y probe-rs-tools

# 3. sccache. The global ~/.cargo/config.toml sets `rustc-wrapper = "sccache"`,
#    so builds die with "could not execute process `sccache`" without it.
cargo binstall -y sccache

# 4. udev rule so probe-rs can open the USB-JTAG as a normal user (THE sudo step).
#    Without it probe-rs errors "failed to open device (errno 13)". Note `probe-rs
#    list` still works read-only, so a missing rule looks fine but is not:
#    flashing needs write access.
#
#    The upstream probe-rs rule file matches with ATTRS{} (device-or-parent) and
#    did NOT fire for the ESP32-S3 on this machine's udev (verified with
#    `udevadm test`: the file is read but no rule matches, MODE stays 0664, no
#    uaccess tag). Match the device's OWN attrs (ATTR) instead. GROUP="wheel"
#    grants access directly (pete is in wheel) so it does not depend on
#    logind/seat; uaccess is a bonus for the active desktop session.
echo 'SUBSYSTEM=="usb", ATTR{idVendor}=="303a", ATTR{idProduct}=="1001", MODE="0660", GROUP="wheel", TAG+="uaccess"' \
  | sudo tee /etc/udev/rules.d/70-esp32s3-jtag.rules
sudo udevadm control --reload-rules
sudo udevadm trigger --action=add --attr-match=idVendor=303a
# GROUP="wheel" is applied by udev directly, so no physical replug is needed for
# access. (uaccess only re-applies on a real device add/replug.)
```

Confirm access with `probe-rs info --chip esp32s3`: the node becomes
`group=wheel crw-rw----` and it attaches (`Xtensa Chip IDCODE ...`).

```shell
# 5. Wi-Fi credentials. No firmware carries one: each board reads its own from
#    its `secrets` flash partition, written from this directory's sealed
#    secrets.toml. Set the records once, then write each board's role (a dry
#    run until its `execute` form; with two boards, PROBE_RS_PROBE names one).
beet secrets/set WIFI_SSID --role=env_var
beet secrets/set WIFI_PASSWORD --role=env_var
beet board/secrets/station/execute
cp .env.example .env   # optional: a static IP, the socket server, BEET_REMOTE_URL
```

Note the build honours a global `CARGO_TARGET_DIR` if set (this machine points it
at `~/.cargo_target`), so the firmware ELF lands there, not in the project-local
`target/`.

## Environment setup (required before building)

The Xtensa toolchain comes from `espup`, not stock rustup. Every shell needs the
env vars sourced, from the repo root:

```shell
. ./esp-env.sh   # espup's ~/export-esp.sh, plus bindgen's GCC sysroot
```

`esp-env.sh` wraps espup's `~/export-esp.sh` (PATH, LIBCLANG_PATH) and exports
the GCC sysroot `rquickjs-sys`'s bindgen reads newlib's headers from, taken from
the active GCC, so an espup upgrade needs no edit here. The toolchain is pinned
in `rust-toolchain.toml` (the `esp` channel). Build failures with linker,
libclang or `stdio.h not found` errors are almost always an unsourced
`esp-env.sh`.

## Commands

```shell
cargo build --release    # compile
cargo run   --release    # flash + monitor (probe-rs runner)
cargo test               # on-hardware tests (beet's testing_embedded harness)
```

Target, runner and `build-std` are configured in `.cargo/config.toml`.

Format with `just fmt` (`just fmt --check` to verify), never bare `cargo fmt`. Unlike beet's recipe it passes `-p`, not `--all`, formatting only this crate and `macros`: `--all` would also reach `../beet`.

`just test-all` compiles every target without a board and fails on any warning, the suite run on main each night. Each board's firmware is linked as it ships (`check-firmware`), and the stick's tests with them. The other tests, the variants and the examples are only checked (`check-all`), so one that fails as it links is found by building it. `just test` runs the on-device suite with a board attached, `just test-m5-stick-s3` the M5StickS3's and `just test-m5-core-s3` the M5CoreS3's.

A board is declared in `src/board/`: its parts as entities naming their pins, which each driver claims from `Hardware`, and its flash layout as `boards/<board>/partitions.csv`. A firmware is built for one board, its feature naming it (`board::TargetBoard`, the DevKit unless ie `m5_stick_s3`, `beet build --board=m5-stick-s3`), and carries that board's layout, which `cargo run`, `cargo test` (`scripts/probe-run.sh`, the cargo runner) and `scripts/board.sh` flash it with (`scripts/partition-table.sh`), so no flash names a board. A role's secrets are written where the table the board was flashed with puts them.

The `store` partition holds `FlashStore` (`src/flash_store/`), a beet `BlobStore` over littlefs. It sits in 64 KiB blocks of its own, so an app flash leaves it alone, and a layout that moves or resizes it loses what it holds. One worker owns the flash: anything else that writes to it goes through that worker, and the secrets are read before it starts. `just test-host` runs its suite over a simulated flash, the power cut at every write and erase. `just test` runs beet's `store_test` over the board's own partition, emptying it.

**`cargo run` does not exit.** The probe-rs runner flashes and then attaches an
RTT/`defmt` monitor that streams output indefinitely, it never returns on its
own. When running non-interactively (e.g. from an agent), always wrap it in a
timeout so it detaches after capturing output.

**Size the timeout to clear the flash first.** The timeout also kills the
erase/program/verify that runs *before* any RTT appears, so too short a window
aborts mid-program and leaves the chip in an unknown state (a silent app that
looks like dead hardware). The full `alvik` release build (~2.5 MiB) takes
~100-110s to flash before it streams. `cargo run` may rebuild and reflash even when a chip was flashed before; it is never an attach-only command. A 30s timeout can therefore interrupt programming. Use an explicitly attach-only probe-rs command against a confirmed existing ELF for a short monitor session, not `cargo run`. Give any build/flash invocation a generous window:

```shell
timeout -s INT 240s cargo run --release --features alvik     # may build/reflash, then monitor
```

The window must cover compilation as well as programming; extend it when a cold build needs longer. Do not substitute a short timeout for an attach command.

## Gotchas

- **Don't `mem::forget` esp-hal drivers** — their `Drop` resets the peripheral
  and cancels in-flight DMA; forgetting leaves hardware in a bad state.
- `esp-hal`'s core is 1.0-stable, but **most ancillary crates and many peripheral
  drivers are unstable and not covered by SemVer**. Pin dependencies; `cargo
  update` can break unstable features. Read migration guides between releases.
- Per-chip API docs: <https://docs.espressif.com/projects/rust/> — pick ESP32-S3.

## Hardware

Dual-port ESP32-S3 DevKit, brought up and verified 2026-05. Day-to-day:

- **Use the `USB` port** (native USB-Serial-JTAG `303a:1001`, what `probe-rs`
  drives), not `COM` (a CH340 UART bridge — serial only, no JTAG).
- **Keep `COM` unplugged while using `probe-rs`** — its auto-reset lines can tug
  `GPIO0`/`EN` into download mode.
- Once the udev rule from "First-time machine bootstrap" is installed, `probe-rs
  list` shows `ESP JTAG -- 303a:1001` and can flash. Note enumeration works
  read-only even without the rule, so `probe-rs list` succeeding does not by
  itself prove flashing will work.
- **On-board addressable LED (WS2812) is on `GPIO48`** (`Esp32S3DevKit::LED`), driven over RMT. See
  `examples/led/blinky.bsx` (RGB hue fade) and `examples/led/led_scan.rs` (the
  GPIO scanner that found it).
- **Two+ boards at once:** each appears in `probe-rs list` with its own serial;
  the `.cargo/config.toml` runner sets no `--probe`, so target one explicitly,
  e.g. `probe-rs run --probe 303a:1001:<SERIAL> --chip esp32s3 … <elf>`.
- **Board in `lsusb` as `303a:4001` but missing from `probe-rs list`:** its
  firmware grabbed the USB-OTG port as a CDC serial (`/dev/ttyACM*`), hiding the
  native JTAG. Enter download mode (hold `BOOT`, tap `RST`) to restore
  `303a:1001`, then flash and cold-boot.
- **M5StickS3** (M5Stack, `board::M5StickS3`, the `m5_stick_s3` feature): an 8 MB flash, so a firmware not built for it carries the DevKit's 16 MB layout, which probe-rs refuses. Its firmware is built for size and held by `scripts/board.sh` to the budget `main.bsx` declares for it. Its on-device tests are two images under the same flags, the store's its own over the layout it ships with, since the rest leave no room beside them (`partitions-storeless.csv`), and so empty the store. Its buttons press what a document claims for them and never scroll, so the display scrolls those elements into view (`RevealClaims`). Its power chip can hold it in download mode, see "M5StickS3: download mode held by its power chip" in troubleshooting.
- **M5CoreS3** (M5Stack, `board::M5CoreS3`, the `m5_core_s3` feature): its rails, resets and backlight are behind two power chips on the bus its touch controller shares (`I2cBus`), and its PSRAM is quad, never probed as octal, whose pins are its display's. A finger is its only input (`Finger`): a tap presses once lifted, and one that travels scrolls.
- **alvik**: If there's an Arduino Alvik plugged in, it's safe to assume that it is in an upright position and wheels are not touching the ground so you should freely test motors etc as needed.

If a flash succeeds but no `defmt` ever appears (probe-rs scans for RTT
forever), the chip is stuck in download mode: **the app isn't running, so don't
mistake it for a dead peripheral** (a silent app looks exactly like a broken
LED/sensor). Cold-boot (unplug ~10s, leave `COM` out, replug `USB`) before you
start debugging hardware. See the "sticky download mode" entry in troubleshooting.

## Deeper reference

A full `esp-rust` skill (project generation, hardware setup, esp-hal coding
patterns, troubleshooting) lives in-repo at `.agents/skills/esp-rust/`.

All troubleshooting is located at `.agents/skills/esp-rust/troubleshooting.md`



## Verification


After making code changes, we need to verify on device if it's plugged in. Ensure everything is compiling, re-upload to the device which is plugged in, and verify all good
