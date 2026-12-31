# beet_esp

Embedded firmware for the [beet](https://github.com/mrchantey/beet) project,
targeting the **ESP32-S3** (Xtensa).

`no_std` Rust on `esp-hal`, with async via embassy and connectivity via
`esp-radio` (Wi-Fi + BLE).

## Quickstart

```sh
. ./esp-env.sh && cargo run --release        # flash the firmware, its entry `firmware.bsx`
beet load examples/led/blinky.bsx             # push a scene to it
```

Every example is a scene in `examples/<group>/`, pushed to the running firmware rather than built, see `examples/README.md`.


## Stack

- **HAL:** `esp-hal` 1.1 (`no_std`, bare metal)
- **Async runtime:** embassy (`esp-rtos`)
- **Connectivity:** `esp-radio` — Wi-Fi (`embassy-net`/`smoltcp`) and BLE (`trouble-host`), with COEX
- **Heap:** `esp-alloc`
- **Logging:** `log`/`tracing` over RTT
- **Panic handler:** the crate's own RTT handler (the on-device test build swaps in a semihosting exit)
- **Flash/debug:** `probe-rs` (ESP32-S3 native USB JTAG — no external probe needed)

## Prerequisites

- Espressif Rust (Xtensa) toolchain via [`espup`](https://github.com/esp-rs/espup):
  ```shell
  cargo binstall espup && espup install --targets esp32s3 --toolchain-version 1.98.1.0
  ```
  The version is pinned because espup defaults to the newest non-prerelease build, which can trail the `rust-version` bevy requires, and 1.99.0.0 reorders `global_asm!` blocks so esp-hal's `.rwtext` literals fail to link.
  Then source the env in each shell (sets `LIBCLANG_PATH` etc.):
  ```shell
  . ./esp-env.sh
  ```
- [`probe-rs`](https://probe.rs) for flashing, monitoring and on-chip debug.

The pinned toolchain is recorded in `rust-toolchain.toml`.

## Storage

`<FlashStore/>` is a beet `BlobStore` on the board's own flash, 1 MiB of it on the DevKit and 192 KiB on the M5StickS3. A file is replaced whole or not at all whenever the power goes, and what is stored outlives a reset and a new firmware. A path takes up to 249 bytes, `%`, a control character and each byte outside ASCII counting three. A file sent over HTTP is held in memory first, so is at most the server's `ServerLimits` `max_body_bytes`, 256 KiB unless it says otherwise. See [`examples/app/flash-store.bsx`](examples/app/flash-store.bsx).

## Build, flash, test

```shell
cargo build --release          # compile
cargo run   --release          # flash + monitor (probe-rs runner)
cargo test -p beet_esp --lib   # on-hardware tests (beet's own harness, see src/device_test.rs)
```

How large the M5StickS3's firmware is of Beet, on any machine and with no esp toolchain:

```shell
just size                           # its growth since the size last kept, by crate
just size m5-stick-s3 --keep        # and keep this one, in `sizes/`
just size m5-stick-s3 --keep --image 7963120   # with what `board.sh build` prints for these commits
```

It links `BeetRuntimePlugin`, all the firmware holds of Beet, with the features `main.bsx` declares, and fails where the image it foresees is past the declared `size_budget_kib`. It leaves out the drivers, the script engine and the flash store. See `scripts/firmware-size.py`.

The target (`xtensa-esp32s3-none-elf`), runner and `build-std` are configured in
`.cargo/config.toml`.



### ESP32-s3

# ESP32-S3-WROOM-1 Variants

| Variant | Flash | PSRAM | Temp Range | Notes |
|---|---|---|---|---|
| N4 | 4 MB (Quad SPI) | — | –40 ~ 85 °C | Entry-level, no PSRAM |
| N8 | 8 MB (Quad SPI) | — | –40 ~ 85 °C | |
| N16 | 16 MB (Quad SPI) | — | –40 ~ 85 °C | |
| H4 | 4 MB (Quad SPI) | — | –40 ~ **105 °C** | High-temp industrial variant |
| N4R2 | 4 MB (Quad SPI) | 2 MB (Quad SPI) | –40 ~ 85 °C | |
| N8R2 | 8 MB (Quad SPI) | 2 MB (Quad SPI) | –40 ~ 85 °C | |
| N16R2 | 16 MB (Quad SPI) | 2 MB (Quad SPI) | –40 ~ 85 °C | |
| N4R8 | 4 MB (Quad SPI) | 8 MB (Octal SPI) | –40 ~ 65 °C | Octal PSRAM; note narrower temp range |
| N8R8 | 8 MB (Quad SPI) | 8 MB (Octal SPI) | –40 ~ 65 °C | |
| N16R8 | 16 MB (Quad SPI) | 8 MB (Octal SPI) | –40 ~ 65 °C | Used by the **Arduino Nano ESP32** (via u-blox NORA-W106) and therefore the **Arduino Alvik** |