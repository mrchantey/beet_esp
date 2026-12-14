# beet_esp


ESP32-S3 embedded firmware for the [beet](https://github.com/mrchantey/beet)
project. `no_std` Rust on `esp-hal`.

Always begin a conversation with 'gday pete'.

## Context

This is a downstream library of the primary beet project at `/home/pete/me/beet`, depended on by path. Beet's conventions are inherited through the synced block at the bottom of this file (refreshed by beet's `downstream-sync` skill); where this header conflicts with the block, the header wins. You have permission to make changes as required, but do not commit them, so the user can review.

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
# 5. Wi-Fi credentials. The firmware reads BEET_WIFI_SSID / BEET_WIFI_PASSWORD
#    via env! at compile time (build.rs exposes them from .env), so the build
#    fails without them. Copy the template and fill in your network.
cp .env.example .env   # then edit BEET_WIFI_SSID / BEET_WIFI_PASSWORD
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
- **On-board addressable LED (WS2812) is on `GPIO48`**, driven over RMT. See
  `examples/blinky.rs` (RGB hue fade) and `examples/led_scan.rs` (the GPIO
  scanner that found it).
- **Two+ boards at once:** each appears in `probe-rs list` with its own serial;
  the `.cargo/config.toml` runner sets no `--probe`, so target one explicitly,
  e.g. `probe-rs run --probe 303a:1001:<SERIAL> --chip esp32s3 … <elf>`.
- **Board in `lsusb` as `303a:4001` but missing from `probe-rs list`:** its
  firmware grabbed the USB-OTG port as a CDC serial (`/dev/ttyACM*`), hiding the
  native JTAG. Enter download mode (hold `BOOT`, tap `RST`) to restore
  `303a:1001`, then flash and cold-boot.
- **alvik**: If there's an Arduino Alvik plugged in, it's safe to assume that it is in an upright postion and wheels are not touching the ground so you should freely test motors etc as needed.

If a flash succeeds but no `defmt` ever appears (probe-rs scans for RTT
forever), the chip is stuck in download mode: **the app isn't running, so don't
mistake it for a dead peripheral** (a silent app looks exactly like a broken
LED/sensor). Cold-boot (unplug ~10s, leave `COM` out, replug `USB`) before you
start debugging hardware. See the "sticky download mode" entry in trouibleshooting.

## Deeper reference

A full `esp-rust` skill (project generation, hardware setup, esp-hal coding
patterns, troubleshooting) lives in-repo at `.agents/skills/esp-rust/`.

All troubleshooting is located at `.agents/skills/esp-rust/troubleshooting.md`



## Verification


After making code changes, we need to verify on device if it's plugged in. Ensure everything is compiling, re-upload to the device which is plugged in, and verify all good

<!-- beet:sync:begin, beet's AGENTS.md refreshed by the downstream-sync skill, do not hand-edit -->
# Agent Instructions

You are the coding agent for the beet project.

Beet is a pre-release (no current users) Atmospheric OS for homegrown tech built on the bevy game engine, in the lineage of user-modifiable software like smalltalk and hypercard. `site/routes/docs/about.md` argues its principles and `site/routes/docs/glossary.md` fixes every word (a binary is a `runtime`, never an `app`).

## Core Principles

1. Beet is entirely configurable. Like pressing 'play' on a fresh game editor scene, running a beet binary does absolutely nothing by default and makes no assumptions about the kind of tool the user is creating.
2. Beet is target agnostic. Everything everything everything. Http servers run on wasm, tui servers run on ssh etc. Use `AncestorQuery<&BlobStore>` instead of `fs_ext`, and a `TableStore` for rows, which is declared and never implied by a blob store. In general `FsStore` must only be inserted explicitly in tests.

## This file

Every agent reads this file, so it keeps only what every session needs and stays under ~16KB: a new subsystem gets one pointer line below, its cheatsheet in its crate docs, any procedure in a skill. A skill only this repo runs lives in `.agents/skills`; one a downstream also needs lives in the shared `~/.agents/skills` (`/home/pete/me/arch-config/stow/agents/.agents/skills`), named `beet-*` when it is about beet.

Situational cheatsheets, read before touching the subsystem:

- Actions: one-per-entity, overloads, providers, `#[field]`, facets: `crates/beet_action/README.md`
- Servers and the lifecycle verbs: `crates/beet_net/README.md`
- Cloud resources: stacks, grants, buckets, jobs, a box's ssh authority: `crates/beet_infra/README.md` + `.agents/skills/infra-deploy`
- Deploy credentials, `<stack>/deploy`, a package's `all/deploy` and `--elevated` (no mint verb; relay a refusal to the operator as is): `crates/beet_infra/README.md`, "Deploy, and deploy elevated"; a package's own AWS account (`<AwsAccount/>`, `beet aws --account`) and a person's way in (`<IdentityCenter/>`, `beet sso login`): "The AWS account"
- AWS calls (`AwsClient`, signed, every target, no SDK or cli): `crates/beet_net/src/client/aws/mod.rs`; asking the operator: `OperatorPrompt`
- The beet CLI, entries, wasm binaries, making any binary a beet runtime: `crates/beet-cli/README.md` + `crates/beet_router/src/launch/mod.rs`
- Styling: `crates/beet_ui/src/style/mod.rs`
- Scene editing (tree, inspector, entity and component pickers): `crates/beet_ui/src/widgets/scene_editor/mod.rs`
- Rendering (web + charcell): the `beet-rendering` skill
- Audio and video devices, the voice pipeline, and hearing them on this machine's virtual devices: `crates/beet_av/README.md` + `.agents/skills/audio-rig`
- Tables (`TableStore`, `JsonTableStore`, rows, preconditions, partitions, record tables, capabilities, the wire, Durable Objects): `crates/beet_net/README.md`, "Tables"
- Derived files (`Derivation`, `<Derive/>`, `beet check`'s stale or missing one): `crates/beet_net/src/store/derivation.rs` + `Provenance`'s module docs
- Secrets (the age identity, `secrets.toml`, the `vault`/`secrets` verbs, the `SecretStore` seam every secret a process reads or a deploy mints goes through): `crates/beet_core/src/secrets/mod.rs` + `site/routes/docs/secrets.md`
- Atproto (records and their primitives, an account's `Pds` scoped to its public repo or a space, a space's syncer, the converge, `<AtprotoAccount/>` and its OAuth login, the live test account): `crates/beet_core/src/atproto/mod.rs` + `crates/beet_net/src/atproto/mod.rs`; the standard.site records: `crates/beet_router/src/router/site/syndication/standard_site/mod.rs`
- The compiler (a branch into scene, branch and package records, `SceneMeta`, `PackageMeta`, `LexiconDef`, `beet compile`): `crates/beet_scene/src/compile/mod.rs` + `crates/beet_core/src/package/mod.rs`
- Lexicons (a tree rendered as, or parsed from, one atproto lexicon object by NSID, beside the media type registries; `UnknownLexicon`): `crates/beet_ui/src/lexicon/mod.rs`

## Workflow

- given a plan or list of work, just do it, dont ask which to start with
- when you think you're done, reread the instructions for any you missed.

## Conventions

- American spelling in code and prose: `color`, `favorite`, `behavior`.
- Order trait bounds and function parameters lowest to highest specificity: `'static + Send + Sync + Debug + Default + Clone + Reflect + Component`, `fn foo(world: World, entity: Entity, value: Value)`.
- prefer method chaining over if statements, but dont use `.for_each(..)`: `for child in children.iter().filter(..)` is correct.
- Prefer `use crate::prelude::*` / `use other_crate::prelude::*` over individual imports.
- Beet is cross-platform: use `fs_ext`, `env_ext` instead of `std::fs`/`std::env`, adding missing methods as needed.
- prefer `beet::prelude::cfg_if!` over attributes where appropriate
- The one canonical store a runtime runs from is the **package store**: `PackageStore` for types, `package_store` for idents, "package store" in prose (never "site"/"entry"/"app" store), enforced one per world. Every other `BlobStore` is a plain store, named by a `StoreRef`, or one field per role where a consumer needs several, or scoped out of an ancestor by a `DirPath`. Its deploy-side declaration is the store block carrying `PackageStoreBlock`, found by type through `PackageStoreQuery`, never by label. Its runtime rows live in the one `TableStore` it designates `PackageTableStore`, resolved relative to the asking entity (`PackageTableStoreQuery`), never world-wide.
- Never scatter new env vars: config flows through request params, and an extractor declares a param by taking it, so `--help` documents it: a route or an `#[action]` middleware in its signature (`#[param] fix: bool`, `entry: Params<EntryParams>`), a hand written one with `app.install(SubtreeParams::declare_on::<Server, T>())`. Every `CliServer` is strict (a lenient command takes `any: AnyParams`); named groups and the launch only knobs no route takes are `crates/beet_router/README.md`, Params. `BootstrapConfig` describes ONE process launch: read with `BootstrapConfig::get()`, construct only to launch another process (`ChildProcess::with_bootstrap`).
- Never run `cargo fmt`: `just fmt` pins the nightly `rustfmt.toml` needs and passes `--all`; bare `cargo fmt` makes a huge bogus diff.
- The format is chosen at the edge: code holds serde types and `MediaType`'s serde or a format registry picks the bytes, never a `json_ext::`/`postcard::`/`toml::` call unless the format is the protocol (an http api's json, atproto's dag-cbor, a file whose name fixes it). JSON is beet's own, exact for every float: `json_ext` for a serde type, `Value::parse_json`/`to_json_string` for a value, `value!` for a literal; `serde_json` is only the reference beet_core's conformance tests compare against.
- `HashMap`, `HashSet`, `Instant`, `Result` etc are re-exported from `beet_core::prelude::*`, optimized for beet (cross-platform, faster non-crypto), only use others with good reason. Prefer `SmolStr` for strings likely to be small.
- Always use `bevyhow!{}`, `bevybail!{}` unless a consumer needs the error type, then `thiserror` (now no_std). Never wrap errors (`.map_err(|e| bevyhow!("{e}"))?`): `BevyError` implements `From<E: Error>`, just use `?`.
- Where a `Result` cannot be returned (component hooks, commands, async tasks), raise through `World`/`Commands`/`AsyncWorld` `::handle_command_error`, never `panic!`, `debug_assert!` or a bare `error!`; a hook reaches it via `DeferredWorld::commands()`.
- Continue `long().method().chains()` rather than storing temporaries; the `xtend.rs` blanket traits assist: `.xmap()` is `.map()` for any type, `bar(bazz).xmap(foo)` not `foo(bar(bazz))`, `.xok(foo)` not `Ok(foo)`.
- Getters/setters: `#[derive(Get,Set,SetWith)]`, never by hand, adjusting the macros for a new use case. A validated string newtype over `SmolStr` derives `StringPrimitive`, its `parse` the one way in, never a `Default` its `parse` refuses.
- Utility modules have the `_ext` suffix, are reexported as `pub mod`, and callers keep the qualifier: `async_ext::do_async_thing().await`.
- Free items: a top-level `pub fn`/`pub const`/`pub static` is permitted only in a `*_ext` module, a sanctioned namespace module (ie `js_runtime::cwd()`), a `#[template]` constructor, or generated code; everything else is an associated item on its type, or not pub. Bevy systems and observers stay free fns but private, registered by their plugin. Visibility is private until needed, for types as well as functions. Audit recipe: the `beet-audit-free-fns` skill.
- git: never create branches or make commits unless explicitly told to, whatever the checkout state; keep things as unstaged changes.
- never pass through bundles unnecessarily: `fn default_router(bundle: impl Bundle) -> impl Bundle` is pointless and obscures the signature
- Unless explicitly told to, never create extension methods on `App`, `World`, `EntityRef`, `Commands` or their async/mut counterparts. A registration is an installer (`crates/beet_core/src/bevy_utils/install.rs`), the type or value deciding what it registers: a `TypeInstaller` installed by type, `app.install_types::<(Route, Redirect)>()` (a template), or an `Installer` installed by value, `app.install(LeafletRenderer)` (a doc renderer, a constructor returning `impl Installer`); a bevy `Plugin` is both, installed only when absent; tuples install in order.
- An `#[action]` route spells its path `#[action(route = "..")]`, never a hand `#[require(PathPartial = ..)]`.
- The erased-provider pattern, for any swappable backend (`BlobStore` over `BlobProvider`, `TableStore` over `TableProvider`, `SecretStore` over `SecretStoreProvider`): a provider trait (`'static + Send + Sync`, `box_clone`, `id`, `describe`, async methods as `SendBoxedFuture`), a handle wrapping the trait object in an `Arc` that is `Clone + Component` with a redacting `Debug` and the typed conveniences, a reflect declaration per provider whose attach observer lands the handle on the declaring entity, and a `SystemParam` that resolves it; a downstream provider is exactly those three pieces and nothing in the crate names it.
- Web APIs: use the rust wrappers in `beet_core::web_utils` (`AnimationFrame`, `IntervalStream`, `HtmlEventListener` are `Stream`s), never a raw `wasm-bindgen` `Closure` at the call site, since a wrapper owns its lifetime in `Drop`; a missing wrapper is a reason to add one.


## Testing

- We use the custom `beet_core::testing` runner and matchers in all crates; all tests use `#[beet_core::test]` (inside `beet_core` itself, `#[crate::test]`, see its Cargo.toml).
- Never test the whole workspace: specify the crate (`cargo test -p beet_core`) and `tail` the output (always with `just test-all`).
- wasm tests: beet cannot run doctests, so always specify `--lib` or `--test` for wasm
- for complex output use `.xpect_snapshot()`, updating with `--snap`
- unit tests belong at the bottom of the file; the need for integration tests is rare
- Only test what needs testing (not accessors or builders). No `test` prefix: `adds_numbers`, not `test_adds_numbers`.
- Matchers chain: `some().long().chain().xpect_contains("foo").xnot().xpect_contains("bar")`. They never replace `.unwrap()`/`.unwrap_err()` when you just want the value.
- scene tests: `ScenePlugin::world()` (any plugin set's `world()`, ie `<(ScenePlugin, DocumentPlugin)>::world()`), insert required resources, then `world.spawn_template(rsx!{ <div/> }).unwrap()`
- by default only test files are logged; use `--log-cases` to see individual cases
- site docs: `cargo run -p beet-cli -- check site` lints every route after a change under `site/`.

## Debugging

- The two main causes of ECS bugs are (1) missing components: an entity lacked what a system or observer expected, and (2) incorrect traversals: a traversal assuming a structure a refactor has changed. Inspect with `world.log_component_names(entity)`.
- The `related!` and `children!` macros are *set* not *insert* instructions, clobbering any existing relations.
- **stdout is the program's answer, stderr is everything else.** Never `println!`, it is silent in wasm. Logging uses `error!`/`warn!`/`info!`/`debug!`, on stderr; `cross_log!` writes stdout and is ONLY for the answer itself (a streamed response body, a rendered result), so a one-shot pipes clean. Temp dumps: `foo.xprint()`; control-flow log points: `breakpoint!()`.
- In wasm, `app.run()` immediately returns `AppExit::Success`; use `app.run_async()` to run to completion.
- a bug found in real use (examples, `site/`) is never just fixed: isolate it, understand it and add a regression test.

## Bevy Cheatsheet

- Observers can accept closures capturing their environment, systems cannot: use input parameters, `fn my_system(foo: In<Foo>, ..)`.
- prefer `world.spawn((Parent, children![(Child, ..)]))` over a second spawn with `ChildOf`, unless the child entity needs tracking.
- Formalize any remotely complex traversal as a `SystemParam` (see `card_query.rs`) or use the existing helpers (`AncestorQuery`, `RenderTreeQuery` for any walk over a rendered tree, which steps through each `Portal`, ..); never traverse with world directly: `world.with_state::<MyQuery>(|my_query| ..)` or `world.run_system_once(..)`.
- Prefer `Populated` over `Query`, which skips the system when the query is empty; for an 'any of these queries' pattern use `.run_if(|a, b| !a.is_empty() || !b.is_empty())`.
- A `#[template]` is a constructor returning `impl Bundle` (or `()` for effects, or `Result<impl Bundle>`), not a UI-only thing; `#[template(system)]` takes `SystemParam`s and does arbitrary ECS work at build time. Prefer a `<MyThing/>` template over a reflect-marker + `On<Insert<Marker>>` observer: it expands away at build, leaving no component to re-fire on scene reload.
- Component hooks: `#[component(on_add = ...)]` accepts a call yielding a closure: use the constructors in `beet_core::bevy_utils::hook_ext`, `observe(my_observer)` for observers watching the entity, `entity_hook(|entity| ..)` for `EntityCommands` work.
- A command aimed at an entity another task may despawn (a server's connections) must tolerate its absence: `try_insert`, `try_remove`, `try_trigger_target`. Since `EntityWorldMut::despawn` flushes the queue after removing the entity, an observer's deferred command often lands on a gone target and panics.

## BSX Cheatsheet

Full authoring rules: `crates/beet_scene/src/formats/bsx/mod.rs`. The ones every session needs:

- **Every entity is authored under the tag of the type it most *is***, never a `<div>` with the real type in a spread: `<Route path="deploy" {ExchangeSequence}>`, not `<div {(Route{path:"deploy"}, ExchangeSequence)}>`. Between co-located types the entity's action wins (`<Repeat {RunThread}>`), absent an action the noun it names. `<Fragment>` is the plain grouping, `<Tag/>` spawns its own entity, `{Spread}` adds to the current one. A bare attribute or tag means what HTML means, `bx:` marks beet's: a prefab is `<template>`, a slot `<slot>`, a script beet runs `<script bx:run>`.
- **A `bx:` directive is sugar for explicit BSX**, rewritten as a document lowers to a scene body, with no world (`bx:onclick` is a child `<script bx:event="click">`); a `#[template]` needs one, run at spawn. `app.install(MyDirective)` adds one; an unmatched `bx:` key refuses the document.
- **Features remove components, never entities, unless the node is an effect.** A document loads whole in every binary: an unregistered uppercase tag or spread is held with its value in the entity's `Unregistered` and a tag still builds its children. `bx:cfg` is the one exclusion mechanism, pruning an effect's subtree as its scene links and leaving a `CfgExcluded` tombstone; `<RequireCfg cfg=".."/>` asserts the same condition and refuses the whole load.
- **A runtime runs from records**: the launch compiles the entry's package (its directory) to `.beet/pds/` (or reads `--package=at://..`), activating its entry from the verified record; `<RequireCfg/>` refuses a load set before any fetch, beside a `<Sequence>`, and `<Secrets>` load first. A provider address (`AwsRegion`, `CloudflareAccount`, `CloudflareZone`) is a spread on the stack or an ancestor, resolved by ancestry from the entity that asks, never an environment variable.
- **Another document is an `Instance`, by path**: `<Instance document="widgets/Card.bsx" props={{title:"Hi"}}/>`, `./` from its document, else from the entry's directory.
- A `Router` is a **url space**: its subtree's routes root at it and it owns its own `RouteTree`, so a whole site mounts under a command route with urls still rooted at `/`. Resolve with `RouteTree::of`, not `entity.get::<RouteTree>()`.
<!-- beet:sync:end -->
