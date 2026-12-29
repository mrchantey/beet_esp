# examples

Every example is a scene, a hand-authored `.bsx` document pushed to a running firmware and loaded under its scene server's router, with no build step: edit a file and push it. The firmware itself is the scene `../firmware.bsx`, baked in and loaded on boot.

```sh
beet load examples/alvik/drive.bsx    # push a scene (--url=http://<device>:8337 targets the device)
beet run dance-routine                # call a route a scene installed
beet dump                             # print the device's current scene
beet clear                            # despawn it and reset the hardware
```

A document from beet's site is a scene too: on the M5StickS3, `beet load ../beet/site/routes/docs/design/counter.bsx` shows the counter its site serves on the stick's display, the front button its `PrimaryInput` and the side its `SecondaryInput`, and on the M5CoreS3 each of its buttons is touched.

Each scene opens with the `<RequireCfg/>` naming the firmware features it needs, so a push to a firmware lacking one is refused naming it. `just firmware <features>` builds a variant, ie `just firmware alvik,sockets`. A scene running on load carries `{RunOnReady}`, one reacting to an event `{RunOn<E>}`, and one installing a route `<RouteAction path="..">`, run with `beet run`.

## Layout

- `esp32/` the bare breakout: `led-script.bsx`, the on-board WS2812 driven by a script.
- `led/` the on-board WS2812: `blinky.bsx`. `led_scan.rs` stays Rust, a GPIO diagnostic with no app.
- `alvik/` the Arduino Alvik, on the `alvik` firmware:
  - `blinky`, `drive`, `sensors`, `servo`, `wheels` and `touch-move` exercise one part of the robot each.
  - `dance-routine`, `square-patrol`, `arc-test`, `spin-test`, `roomba` and `line-follower` install a behavior route.
  - `script.bsx`, a controller scripted over the sensor snapshot, and `rc.bsx`, the `drive/<dir>` and `led/<side>/<state>` routes.
  - `perceive-act-body.bsx` and `-wss.bsx`, the robot as the perceive-act socket body over plain `ws` or pinned `wss`. The `alvik,sockets` firmware bakes the plain one in.
- `app/` beet on the device: `behavior-tree`, `ecs-router` (scripted routes and a visit counter), `flash-store` (files on the board's own flash, and its boots counted) and `kitchen-sink` (LED, routes and fetch together).
- `net/` the network: `http-client`, `http-server`, `mdns-browser`, `mdns-server` and `socket-client`. `bluetooth-client.rs` stays Rust, the BLE driver itself.
- `scripting/` QuickJS: `scripting` and `scripting-watchdog`. `scripting_bench.rs` stays Rust, a measurement a scene would distort.

## Authoring scenes

Scenes are authored from beet's own primitives: `<Sequence>`, `<Repeat>`, `<Parallel>` and `<Fallback>` for control flow, `<EndInDuration duration="50ms"/>` to wait, `<Log message=".." value=$entity:AlvikRobot/RobotPose/>` to log state bound by component, `<Fetch url=".."/>` for a request, `<SetDrive linear=60.0 angular=0.0/>` for the robot's velocity.

The firmware adds its own leaves and pieces, each reflectable:

- `src/alvik/actions.rs`: `<SetLed>`, `<SetWheels>`, `<SetServo>`, `<Rotate>`, `<LineFollowStep>` and `<RoombaStep>`.
- `src/alvik/routes.rs`: the `{DriveHandler}` and `{LedHandler}` route handlers.
- `src/scene.rs` and `src/alvik/scenes.rs`: the `<RouteAction>` binder and the `<LedScript>` and `<AlvikScript>` JavaScript leaves.
- `src/flash_store/`: `<FlashStore/>`, the blob store on the board's own flash.
- `src/extra/`: one-off pieces, the `{CountVisit}` counter, the `{StoredFiles}` and `{CountBoot}` routes over a store, the `{GreetEcho}` socket greeter and the perceive-act body.

The firmware dev loop is `../main.bsx`'s `build`, `flash` and `monitor` routes, each a `<Command>` over `../scripts/board.sh`, `--board` naming the board (`alvik` by default, `m5-stick-s3`, `m5-core-s3` or `devkit`).
