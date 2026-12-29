# Troubleshooting

Symptom → likely cause → fix. Grouped by build, flash/run, and runtime. For
deeper hardware/port issues see `setup-hardware.md`.

## Build errors

| Symptom                                                        | Cause / fix                                                                                                  |
| -------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------ |
| Linker error / `xtensa-esp32-elf-gcc not found` (Xtensa)       | The `espup` environment isn't on PATH. `. $HOME/export-esp.sh` (Unix), or re-run `espup install`. RISC-V doesn't need this. |
| `can't find crate for core` / target errors (RISC-V)           | Target not added: `rustup target add riscv32imc-unknown-none-elf` (C2/C3) or `riscv32imac-unknown-none-elf` (C6/H2). |
| Wrong compiler used on Xtensa / unknown `esp` channel          | Missing toolchain override. Ensure `rust-toolchain.toml` pins `channel = "esp"`, or build with `cargo +esp ...`. |
| `error: rust-src component is required`                        | `rustup component add rust-src` for the active toolchain.                                                    |
| Config change in `.cargo/config.toml` `[env]` not taking effect| `[env]`/`esp-config` options are build-time. Do a **clean build** (`cargo clean`) after editing them.        |
| `--features` ignored when installing a tool via `cargo binstall`| `binstall` fetches prebuilt binaries and can't enable features. Use `cargo install <tool> --features=... --locked` (e.g. esp-config TUI). |
| Wi-Fi/BLE/embassy options fail to compile                      | Dependency rules: `wifi`/`ble-trouble` need `alloc`+`unstable-hal`+`embassy`; `embassy` needs `unstable-hal`. Regenerate or add the deps. |

## Flash / run errors (`cargo run`, espflash, probe-rs)

| Symptom                                                        | Cause / fix                                                                                                  |
| -------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------ |
| `Permission denied` on `/dev/ttyUSB*` / `/dev/ttyACM*` (Linux) | Add user to the serial group (`dialout`, or `uucp` on Arch) and re-login. For probe-rs, install its udev rules. |
| No serial port found / flashes the wrong board                 | Multiple devices: pass `--port <PORT>`. Confirm the cable is a data cable and the board is powered.          |
| `espflash` can't detect chip / wrong chip                      | Run `espflash board-info`. Ensure the `--chip` in `.cargo/config.toml` matches the actual silicon.           |
| Chip stuck at `waiting for download` / new firmware won't run  | Still in Download mode. Reset the board, or flash with `--after watchdog-reset` (USB-Serial/JTAG). Enter download manually: hold **Boot**, tap **Reset**, release Boot. |
| `probe-rs list` shows nothing                                  | Wrong port or unsupported setup. probe-rs needs native USB-Serial-JTAG (C3 rev0.3+, C5/C6/C61/H2/S3) or an external ESP-Prog — **not** a USB-UART adapter. Check udev rules. See `setup-hardware.md`. |
| Board present in `lsusb` as `303a:4001` but absent from `probe-rs list` | Its app firmware claimed the USB-OTG peripheral as a CDC serial (`/dev/ttyACM*`, `bDeviceClass` Misc + CDC ACM), which hides the native USB-Serial-JTAG (`303a:1001`). Enter download mode (hold `BOOT`, tap `RST`) to hand USB back to the ROM serial-JTAG → it re-enumerates as `303a:1001`. Flash, then **cold-boot** (the manual entry leaves it stuck in download — see below). |
| Multiple boards connected / flashes the wrong one (probe-rs)   | Each board shows in `probe-rs list` with its own serial (`303a:1001:<MAC>`). The `.cargo/config.toml` runner sets no `--probe`, so `cargo run` is ambiguous with >1 board. Target one with `probe-rs run --probe 303a:1001:<SERIAL> --chip esp32s3 --preverify <elf>` (or `probe-rs attach …` to just read it). |
| Flashing is very slow                                          | Default baud is 115200. Set `ESPFLASH_BAUD` higher.                                                          |
| probe-rs `--chip` / target mismatch                            | The `--chip` in `.cargo/config.toml` must match the connected chip.                                          |

### Flashes OK but no `defmt`, RTT control block never found (S3 sticky download mode)

Symptom: `cargo run` reports `Finished in Ns` (flash succeeded) but **no `defmt`
ever appears**; `probe-rs` scans for the RTT control block forever
(`RUST_LOG=probe_rs::rtt=debug` shows endless `Scanning at exact address …`); the
exit backtrace shows both cores in ROM (`0x4000_xxxx`), not app IRAM
(`0x4037_xxxx`). The app simply never runs, so `rtt_init_defmt!()` never writes
the control block.

> **Check this FIRST before blaming a peripheral.** A flashed-but-not-running
> app is indistinguishable from dead hardware: the LED never lights, the sensor
> reads nothing, the GPIO never toggles — because no code is executing. If a
> freshly flashed board "does nothing", confirm the boot `info!` line actually
> prints (i.e. the app is alive) before you start scanning pins or suspecting
> wiring. (Lesson from a long session spent pin-scanning a "dead" WS2812 that
> turned out to be a board stuck in download mode.)

Cause: the chip keeps booting into **download mode** instead of from flash.
`probe-rs` only does a soft/JTAG reset, which can't escape it. Two triggers seen
on the dual-port S3 Esp32S3DevKit:

- The one-time manual download entry (hold `BOOT`, tap `RESET`) sets a flag that
  **survives `probe-rs`'s soft reset** — every subsequent `cargo run` re-enters
  download until a true power cycle.
- The `COM` port's CH340 has DTR/RTS auto-reset lines wired to `GPIO0`/`EN`;
  while connected it can tug `GPIO0` low at reset → download mode.

Fix: **full cold-boot power cycle** — unplug the cable ~10s (drains the RTC
domain that latches the flag), leave `COM` unplugged, do **not** hold `BOOT`,
replug the `USB` port. After that the chip does normal flash boot and `cargo run`
works for good.

Confirm boot state on the serial console (`cat /dev/ttyACM*` — the
USB-Serial-JTAG CDC is readable via the probe-rs udev ACL):

- `boot:0x2b (SPI_FAST_FLASH_BOOT)` → good, running from flash.
- `boot:0x.. (DOWNLOAD(USB/UART0))` + `waiting for download` → stuck; cold-boot.

`probe-rs attach --chip <chip> <elf>` reads RTT from an **already-running** app
**without** resetting it — useful to read a live board and to sidestep the
reset-into-download trap.

### A flash that lands in the ROM one time and boots the next

Seen on the M5StickS3 and M5CoreS3: probe-rs reports the flash finished and then nothing, each core stopped at a ROM address (`0x4000xxxx` to `0x4004xxxx`). The chip decides where it boots by the pins it read at its last full reset, and probe-rs's reset keeps that reading. `espflash`'s `--after watchdog-reset` reads them again, and sometimes reads download mode. Bit 3 of `probe-rs read --chip esp32s3 b32 0x60004038 1` says which: set boots the flash, clear the ROM. Where it is clear, reset by the watchdog again until it is set, and never run `espflash` before a flash that does not need it.

### M5StickS3: download mode held by its power chip

On the M5StickS3 the M5PM1 power chip holds `GPIO0` itself: a long press of the power button leaves the ESP32 booting `boot:0x0 DOWNLOAD(USB/UART0)` through every reset an agent can send, the USB-Serial-JTAG's and probe-rs's alike, and an unplug does not clear it, since the stick runs on from its battery. One click of the power button (the operator's) boots it from flash again.

A running firmware reaches the same states without a press, through the chip's `SYS_CMD` register (`0x0C` at I2C `0x6E`), its key `0xA` in the high nibble: `0xA2` reboots the stick and `0xA3` reboots it into download mode (`Pm1::reboot` and `Pm1::download_mode` in `board::m5_stick_s3`). Download mode so entered is held the same way, until a click or a flash.

The chip's `BTN_CFG_1` (`0x49`) bit 7 locks download mode out, recoverable only over JTAG: never set it. Its bit 0 and `BTN_CFG_2` (`0x4A`) bit 0 stop a click rebooting and a double click shutting the stick down, which the firmware writes every boot (`Pm1::power_button_as_input`) since the chip keeps them across an ESP32 reset.

## Runtime / behavior

| Symptom                                                        | Cause / fix                                                                                                  |
| -------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------ |
| No log output at all                                           | Missing logger init or panic handler. Ensure `esp_println::logger::init_logger_from_env()` / `rtt_init_defmt!()` runs first, and a panic handler crate is imported. |
| Logs appear but levels are filtered out                        | Adjust the runtime filter: `ESP_LOG=info` (`log`) or `DEFMT_LOG=info` (`defmt`); defaults live in `.cargo/config.toml`. |
| Heap allocation failures / OOM                                 | Increase `esp_alloc::heap_allocator!` size, or enable `alloc` if you're using `Vec`/`String`/`Box` without it. Consider PSRAM. |
| Async app does nothing / never wakes                           | Scheduler not started. Call `esp_rtos::start(timer, sw_interrupt)` before awaiting (see `writing-esp-hal-code.md`). |
| Wi-Fi/BLE init fails or radio dead                             | `esp-radio` needs the `esp-rtos` runtime running; init radio after `esp_rtos::start(...)`.                   |
| Random data races / corruption on Xtensa with PSRAM            | Atomics in PSRAM are broken on Xtensa — never allocate `Atomic*` into PSRAM. (RISC-V is fine.)               |
| Peripheral misbehaves / DMA never completes after a refactor   | A driver was dropped or `mem::forget`-ten unexpectedly. Don't forget drivers; keep them alive for the transfer's duration. |
| `Async` driver breaks when moved across cores                  | Async drivers aren't `Send`. Move the `Blocking` version, then `.into_async()` on the target core.           |

### `DivideByZero` at a division its code guards

`Exception occurred on ProCpu 'DivideByZero'`, where Rust would panic with a message of its own, is a division the compiler moved ahead of its guard: the Xtensa backend hoists a `quou` that several branches of a `match` share above them, the zero check included, and the instruction traps. Read the trace for the source line, then return before the `match` where the divisor is zero.

### Device client to a same-subnet LAN peer resets (`ConnectionReset`)

Symptom: an outbound `Request::get(...)` from the device to another host on its
own subnet fails with `ConnectionReset`, while the device can still reach
internet hosts and serve inbound connections. The peer's listener (e.g. `python3
-m http.server`) never logs the request.

Cause: usually **the peer host's firewall silently drops the device's SYN**, not
a device bug. The SYN leaves the device correctly (right on-link ARP, right
destination MAC) and reaches the peer's NIC, but the firewall drops it before
the listener, so no SYN-ACK comes back. The device retransmits for its connect
timeout (~10s) then aborts with its own RST — surfacing as `ConnectionReset` (a
timeout-then-abort, not a received RST).

Easy to misdiagnose: the host's own `curl` to its LAN IP works (arrives on `lo`,
which firewalls allow), mDNS works (an explicit `224.0.0.251 udp/5353` allow),
and host→device works (there the device is the *server*, so the SYN never hits
the peer's firewall).

Diagnose and fix:

- `tcpdump -ni <iface> 'host <device-ip>'` on the peer **while** the device
  retries. If the SYN arrives but nothing replies, it's the host. (`tcpdump`
  taps before the firewall, so a dropped SYN still shows on the wire but never
  reaches userspace — that gap is the tell.)
- Check the *active* firewall, not just one tool — `ufw` shows up in `nft list
  ruleset` as the `ip filter` table full of `ufw-*` chains. `sudo ufw status`.
- Open it for the LAN: `sudo ufw allow from <subnet>/24 to any port <port> proto
  tcp`. No device code change.

## Quick diagnostics

```shell
espflash board-info        # chip, revision, features, MAC over serial
probe-rs list              # is a debug probe/JTAG visible?
rustup show                # active toolchain + installed targets
cargo clean && cargo build # rule out stale build / config caching
```

When stuck, a generated project's `CLAUDE.md`/`AGENTS.md` lists the exact
per-crate "Additional configuration" doc links for that project.
