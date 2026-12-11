# scryport agent guide

This guide is for AI coding agents. It is everything you need to launch a GUI application on an isolated virtual display, look at it, drive it with mouse and keyboard, and inspect its logs and exit status, using only the `scryport` CLI.

## 1. What scryport is

scryport runs a Linux X11 application, unchanged, on its own private Xvfb display and lets you control it from the shell.

- Each session has its own Xvfb display. Nothing is ever drawn on the host display, even when `DISPLAY` or `WAYLAND_DISPLAY` is set in your environment.
- Every command prints exactly one JSON object on stdout. Success is `{"ok": true, ...}`; failure is `{"ok": false, "error": {...}}` (see section 8). stderr is empty unless you pass `--verbose`.
- The exit code is 0 on success and non-zero on failure. Branch on `error.code`, not on the exit code alone.
- Exit code 6 means a check did not hold: two images differ, or a scenario expectation failed (`compare`, `test`). Every other non-zero code means the command could not do its job.
- There is no window manager. Windows appear at the position and size the application chose (usually top-left).
- All times are in milliseconds, except `launch --idle-timeout` (seconds).
- Applications that embed a Debug Adapter can also tell you their own state and where their objects are on screen (`inspect`, section 3.1), and some also offer their own log, the frame they rendered and a way to take input events without X (section 3.1). This is optional: everything else works without it.
- The same commands are available as MCP tools through `scryport mcp`, for agents whose host speaks MCP instead of running a shell (section 11, [mcp.md](./mcp.md)).

## 2. Setup

Requirements: Linux with `Xvfb` on PATH (plus `xkbcomp` and the X keyboard data that Xvfb needs). OpenGL applications need Mesa's software renderer; scryport sets `LIBGL_ALWAYS_SOFTWARE=1` for the application automatically.

From a checkout of the repository:

```bash
nix develop                  # provides Rust, Xvfb and the Mesa software renderer
cargo build --release        # binary: target/release/scryport
# or, without a dev shell:
nix build                    # binary: result/bin/scryport
```

Run `scryport` from the dev shell, or put the binary on your PATH. All examples below assume `scryport` is on PATH. `scryport --help` and `scryport <command> --help` print the usage as JSON (`{"ok": true, "help": "..."}`).

## 3. Core workflow

Launch, look, act, look again, check logs and status, stop. This is the whole loop; the example uses `$APP` for the application command and writes screenshots to files you can open.

```bash
scryport launch --width 800 --height 600 -- $APP
scryport screenshot --output before.png
scryport click 400 300
scryport wait stable
scryport screenshot --output after.png
scryport key ctrl+s
scryport logs --tail 5
scryport status
scryport stop
```

Typical output of the first three commands:

```json
{"ok":true,"session":"default","display":":2","pid":377012,"window":{"id":"0x400000","x":0,"y":0,"width":640,"height":480},"session_dir":"/tmp/scryport/default"}
{"ok":true,"session":"default","path":"/work/before.png","width":800,"height":600,"origin":{"x":0,"y":0},"window":null}
{"ok":true,"session":"default","position":{"x":400,"y":300},"button":"left","count":1}
```

Notes:

- `launch` waits until the application's first window is visible, so you can take a screenshot right after it returns. `window` is the main window (`null` with `--no-wait`).
- Read the screenshot PNG with your image viewing tool to see the screen. The screenshot is the whole virtual screen (800x600 here), not just the window. When the application has a Debug Adapter (section 3.1), you can usually skip this and read its state as JSON instead.
- After each input, wait for the application to react: `wait stable` returns when the screen has stopped changing; if the application animates continuously, use `wait frames` when it has a Debug Adapter and a fixed `sleep` otherwise (section 7).
- Always finish with `scryport stop`. It kills the application, Xvfb and the supervisor, and removes the session directory.

### 3.1 Debug Adapter: ask the application instead of looking at pixels

A **Debug Adapter** is a small component an application embeds to answer questions about itself. When it is present you can read the application's state and the list of objects it draws (with their positions on screen) as JSON, find an object by its label, click its centre and check the result, all without analysing a screenshot. The adapter is optional. Applications without one only support the commands of sections 3 to 7 that do not mention the adapter. A developer adds one with [odin-adapter.md](./odin-adapter.md) (Odin) or [c-adapter.md](./c-adapter.md) (C, C++ and other languages that call C); the commands and results are the same for both.

How to tell whether the application has an adapter:

- `scryport status` has an `adapter` object. `adapter.state` is `connected` when the adapter is there and answering, `waiting` when none has connected (yet), and `closed` when it was connected and is gone (`adapter.reason` says why). An application without an adapter stays `waiting` forever.
- `scryport wait adapter` blocks until the state is `connected`. It returns `timeout` when no adapter shows up, which means the application does not embed one (or has not reached its first frame). In that case use the screenshot workflow of section 3, and confirm the result of an action from a screenshot; how a change shows on screen (a colour, a highlight) is specific to the application. Checking `status` right after `launch` is cheaper than waiting for the timeout: an `adapter.state` of `waiting` there does not prove there is no adapter, but `connected` proves there is one.

The data comes from the application. scryport relays it and adds only `screen_bounds`; it does not check that the application tells the truth. Treat it as the application's own report, and fall back to a screenshot when something looks wrong.

Worked example with the raylib fixture of this repository: a 3D scene with five labelled cubes (`alpha`, `beta`, `gamma`, `delta`, `epsilon`). Clicking a cube selects it. The task is to select the cube labelled `gamma` and to confirm it. Build the fixture once with `nix build .#raylib-odin`; the program is `result/bin/scryport-raylib-odin`. Add `--animate` after the program name to make the camera turn continuously, which defeats `wait stable`.

```bash
scryport launch -- result/bin/scryport-raylib-odin --animate
scryport wait adapter
scryport inspect tree --label gamma
# {"ok":true,"frame":181,"nodes":[{"id":"cube-2","type":"graph_node","parent":null,"label":"gamma","visible":true,"bounds":{"x":401,"y":318,"width":93,"height":93},"props":{"position":[0.6,-0.75,-3.0],"selected":false},"screen_bounds":{"x":641,"y":418,"width":93,"height":93}}],"truncated":false}
scryport click 687 464        # centre of screen_bounds: x + width/2, y + height/2 (integer division)
scryport wait frames
scryport inspect node cube-2
# {"ok":true,"frame":186,"node":{"id":"cube-2",...,"props":{"position":[0.6,-0.75,-3.0],"selected":true},"screen_bounds":{...}}}
scryport stop
```

The steps:

1. `launch`, then `wait adapter` (needed because the adapter connects when the application reaches its first frame, which can be after the window appears).
2. `inspect tree --label TEXT` finds the node by label. Use the returned `screen_bounds`, never `bounds`, for the click (see section 5). If `nodes` is empty, no node matched: loosen `--label` or list everything with `inspect tree`.
3. `click` the centre of `screen_bounds`. The position was correct at the reported `frame`. If the scene moves (as with `--animate`, slowly), click right away and re-read the tree if the click misses.
4. `wait frames` returns when the application has presented a few more frames, so its state and screen reflect the click. You need no `sleep` and `wait stable` would never return here.
5. `inspect node ID` (or `inspect state`) shows the result, here `props.selected` is now `true`. For the full application state use `scryport inspect state`; for a single value use `--pointer`, for example `scryport inspect state --pointer /selected` (the fixture reports `"cube-2"`).

The numbers above are examples; yours differ. `bounds` is relative to the application window and `screen_bounds` is the same rectangle on the screen. Without a window manager the window is usually at (0, 0), so the two are often equal.

**Click by node id.** `move`, `click` and `scroll` also take `--node ID`. scryport asks the adapter for that node and inputs at the centre of its `screen_bounds`, so you do not compute it. The samples of this section come from the C fixture of this repository started with its extension methods (`scryport launch -- scryport-c-fixture --ext`, the box `blue` is `box-2`):

```bash
scryport click --node box-2
# {"ok":true,"session":"default","position":{"x":400,"y":240},"button":"left","count":1,"node":{"id":"box-2","frame":7,"screen_bounds":{"x":340,"y":180,"width":120,"height":120}}}
```

`--node` replaces `X Y`, `scroll --at` and `--window`; combining them is a `usage` error. `node.frame` is the frame at which the position was read, so on a moving scene the click can still miss, as with `screen_bounds` read yourself. When the node cannot take input nothing is sent, and the error tells which case it is: `node_not_found` (no such id), `out_of_bounds` with `details.reason` `not_visible` (the application says it is not drawn), `no_bounds` (it has no position on screen) or `empty_bounds` (no area), `out_of_bounds` with `details.x` and `details.y` (its centre is outside the screen), `adapter_error` with `details.reason` `invalid_result` (the application reported bounds that are not numbers), `window_not_found` (no main window), and `adapter_not_connected` or `method_not_supported` as for `inspect node`.

**The application's own log.** `inspect log` returns the entries the application passed to its adapter, numbered by `seq`. It is not `logs`, which shows what the application printed to stdout and stderr. `wait log` waits for a new entry whose message matches a regular expression. Read `last_seq` before the action and wait with `--since`, so an old entry cannot satisfy the wait:

```bash
scryport inspect log --tail 1
# {"ok":true,"session":"default","entries":[{"seq":1,"frame":0,"time_ms":1797008128204,"level":"info","message":"started"}],"last_seq":1,"missed":0,"truncated":false,"subscribed":true}
scryport click --node box-2
scryport wait log --since 1 --match 'selected box-2'
# {"ok":true,"session":"default","entry":{"seq":2,"frame":7,"time_ms":1797008128285,"level":"info","message":"selected box-2"},"last_seq":2}
```

`--since N` selects the entries after `seq` N, `--level warn` only `warn` and `error` (the levels are `debug`, `info`, `warn`, `error`), and `--tail N` at most the newest N (default 50; `truncated` says there were more). `missed` counts entries after `--since` that were no longer in the buffer: scryport keeps the newest 10,000 entries (8 MiB of text) of the session, and they stay readable after the application has exited, so a crash leaves its last entries. Three cautions. An entry can reach scryport a moment after the action that caused it, and entries logged at start-up may not be there yet when `wait adapter` returns, so use `wait log --since` rather than `inspect log` straight after an action. `wait log` sees only the entries still in the buffer, so when an application logs heavily, check `missed` with `inspect log` rather than trust a `timeout`. A full buffer is up to 8 MiB of text in one answer: read with `--since <last_seq>` and a small `--tail`, not everything. An application that offers no log answers `method_not_supported`.

**The application's own frame.** `inspect frame` saves the frame the application rendered as a PNG, like `screenshot` (`--output PATH`, else `<session_dir>/shots/NNNN.png`), and returns `path`, `width`, `height` and the `frame` it was taken at. It is the application's own rendering at its own size, not the X display, so it is the whole window, never the screen:

```bash
scryport inspect frame --output frame.png
# {"ok":true,"session":"default","path":"/work/frame.png","width":640,"height":480,"frame":11}
```

For an application that draws every pixel itself, as the fixtures do, `inspect frame` and `screenshot --window ID` are the same image (`compare` reports 0 differing pixels), so you can check that what the application reports as its frame is what is on the display. A frame that is not valid (the application hands over a file of the wrong size, for example) is `adapter_error` with `details.reason` `invalid_frame`.

**Input without X: `dispatch`.** `dispatch EVENTS` hands input events straight to the application's input handling through its adapter. `EVENTS` is one JSON object or an array of 1 to 64:

```bash
scryport dispatch '[{"type":"pointer_down","x":100,"y":240,"button":"left"},{"type":"pointer_up","x":100,"y":240,"button":"left"}]'
# {"ok":true,"session":"default","frame":15,"events":2}
scryport wait frames
```

The types are `pointer_move` `{x, y}`, `pointer_down` and `pointer_up` `{x, y, button}`, `wheel` `{x, y, dx, dy}` (steps from -100 to 100, not both 0), `key_down` and `key_up` `{key}` (a keysym name, for example `Return`, `Escape`, `Left`, `F5`, `Control_L`) and `text` `{text}` (any UTF-8, up to 4096 bytes). `x` and `y` are window pixels, the `bounds` of a node, not `screen_bounds`. Use `dispatch` instead of `click`, `key` and `type` when the pointer and the focus must not move, when the point is outside the window, when the key is not on the keyboard layout (X input gives `unknown_key`) or the text is not ASCII, or when you need to know in which frame the input arrived (the result's `frame`). Follow it with `wait frames`, because the application usually shows the effect in its next frame. `dispatch` shows that the application's input handling works; it does not show that the real mouse and keyboard reach the application, so keep `click` and `key` for that.

A mistake in `EVENTS` is a `usage` error and nothing is sent. The application may refuse an event it does not handle: you get `adapter_error` and `details.data.index` is the zero-based index of the first event it refused. The events before it were delivered, the ones after it were not. After a `timeout` the application may still receive the events later, because the protocol cannot cancel a request: look at the application's state before you send again, or you may click twice. The JSON is one command-line argument, which Linux limits to 128 KiB; send a long list in several calls. An application that does not take events answers `method_not_supported`.

### 3.2 Visual checks and regression tests

- To see whether an action changed the screen, take a screenshot before and after and run `scryport compare before.png after.png`. The result tells you the number of differing pixels and `bbox`, the rectangle around them, so you do not need to look at both images. Add `--diff diff.png` to get an image that marks the differing pixels in red; open it only when the numbers are not enough.
- If part of the screen keeps changing (a clock, a blinking cursor), exclude it: `compare --mask X,Y,W,H` and `wait stable --mask X,Y,W,H` ignore a rectangle (repeatable).
- To keep a check for later, write a scenario file (JSON: how to launch the application, the inputs to send, and the screens that must look the same). Create the expected screens (baselines) with `scryport test scenario.json --update-baselines`, review the PNG files it wrote, and rerun `scryport test scenario.json` whenever you change the application. It exits with 0 when everything matches.
- When `test` fails, read `error.details.scenarios[].failure`. It names the failing step and, for a screen that differs, `bbox` and `diff_pixels` and the paths of the actual, expected and diff images under the artifacts directory (`scryport-artifacts` by default). Open the diff image only if you need to. If the change is intended, run `test --update-baselines` again and review the changed baselines.
- The scenario format, baselines, reproducibility and CI are in [visual-testing.md](./visual-testing.md). For an application with a Debug Adapter, section 3.4 there is a worked example (find the click point with `inspect tree`, then a scenario that starts with `wait adapter`).

## 4. Command reference

Global flags (accepted by every command): `--session NAME`, `--timeout MS`, `--verbose`.

Default `--timeout`: 10000 for `launch` and `wait ...`, 600000 for `test`, 5000 for everything else. When the deadline passes the command returns `timeout` (exit 4). It never hangs.

### launch

```
scryport launch [--replace] [--width 1280] [--height 800] [--env KEY=VALUE]... [--cwd DIR]
                [--no-wait] [--idle-timeout 1800] [--session NAME] [--timeout MS] -- <command> [args...]
```

Creates the session and starts the application. The screen is `--width` x `--height` (default 1280x800), 24-bit, 96 DPI, US keyboard layout. Everything after `--` is the application command (it must be an executable path or on PATH). `--env` adds or overrides environment variables for the application (repeatable). Without `--no-wait`, `launch` returns when the first window is visible; if the application exits first you get `app_exited` and no session is left behind. If a session of the same name exists you get `session_exists` unless you pass `--replace`.

```json
{"ok":true,"session":"default","display":":2","pid":377012,"window":{"id":"0x400000","x":0,"y":0,"width":640,"height":480},"session_dir":"/tmp/sp9x/scryport/default"}
```

### status

Session and application state. `state` is `starting`, `running` or `exited`; `app.exit_code` and `app.signal` are `null` until the application has exited. Works in every state.

```json
{"ok":true,"session":"default","state":"running","display":":2","width":800,"height":600,"supervisor_pid":377004,"xvfb_pid":377005,"app":{"pid":377012,"command":["./app"],"exit_code":null,"signal":null},"window":{"id":"0x400000","x":0,"y":0,"width":640,"height":480},"session_dir":"/tmp/sp9x/scryport/default","logs":{"stdout":"/tmp/sp9x/scryport/default/app.stdout.log","stderr":"/tmp/sp9x/scryport/default/app.stderr.log","stdout_truncated":false,"stderr_truncated":false},"idle_timeout_s":1800,"started_at_ms":1796503867135}
```

The `status` object also has an `adapter` field that describes the Debug Adapter (section 3.1):

```json
"adapter":{"state":"connected","reason":null,"protocol":1,"name":"scryport-odin","version":"0.1.0","app":{"name":"scryport-raylib-odin","version":"0.1.0"},"methods":["Application.getInfo","Runtime.getState","Scene.getTree","Scene.getNode","Renderer.getMetrics","Renderer.waitFrames"],"connected_at_ms":1796503867135}
```

`state` is `waiting` (no adapter connected yet, or none embedded: every other field is `null`), `connected`, or `closed`. `reason` is `null` unless `closed`, then `disconnected`, `protocol_error` or `version_mismatch`. A `closed` adapter keeps the `protocol`, `name`, `version`, `app` and `methods` it reported at the handshake. `methods` lists what the adapter implements: an `inspect` command whose method is missing returns `method_not_supported`.

### sessions

Lists all sessions of the current user: `{"ok":true,"sessions":[{"session","state","display","pid","supervisor_pid","command","session_dir","started_at_ms"}]}`.

### stop

`scryport stop [--all]`. Stops the session (or every session with `--all`) and removes its files. Returns `{"ok":true,"session":"default","stopped":true}`; with `--all`: `{"ok":true,"stopped":["b","default"]}`.

### logs

`scryport logs [--stream stdout|stderr] [--tail N]` returns the last N lines (default 50) of the application's output. Without `--stream` both streams are returned. Each log is capped at 16 MiB (`truncated` tells you when older output was dropped). Works after the application has exited.

```json
{"ok":true,"session":"default","stdout":{"path":"/tmp/sp9x/scryport/default/app.stdout.log","lines":["..."],"truncated":false},"stderr":{"path":"/tmp/sp9x/scryport/default/app.stderr.log","lines":[],"truncated":false}}
```

### windows

Lists top-level windows (id, title, class, geometry, `visible`, `focused`, `main`, `override_redirect`). Window ids are strings such as `"0x400000"`, accepted by `--window`.

```json
{"ok":true,"session":"default","windows":[{"id":"0x400000","title":"demo","class":"ScryportEcho","instance":"scryport-echo","x":0,"y":0,"width":640,"height":480,"visible":true,"focused":true,"main":true,"override_redirect":false}]}
```

The main window is the first normal (not override-redirect) top-level window that was shown. Menus and tooltips are never the main window.

### resize

`scryport resize WIDTH HEIGHT [--window ID]` resizes a window (default: the main window). Returns the window's new geometry: `{"ok":true,"session":"default","window":{"id":"0x400000","x":0,"y":0,"width":640,"height":480}}`. The application must handle the resize itself; there is no window manager.

### screenshot

`scryport screenshot [--output PATH] [--window ID]` saves a PNG of the whole screen, or of one window with `--window`. `--output` must be a path in an existing directory. Without `--output` the file goes to `<session_dir>/shots/0001.png`, `0002.png`, ... and is deleted by `stop`; use `--output` for anything you want to keep.

```json
{"ok":true,"session":"default","path":"/work/before.png","width":800,"height":600,"origin":{"x":0,"y":0},"window":null}
```

`origin` is the screen position of the image's top-left pixel (nonzero for a window crop); `window` is the window id or `null`.

### move, click, drag, scroll

```
scryport move X Y [--window ID]
scryport move --node ID
scryport click X Y [--button left|middle|right] [--count N] [--hold-ms 50] [--window ID]
scryport click --node ID [--button left|middle|right] [--count N] [--hold-ms 50]
scryport drag X1 Y1 X2 Y2 [--button left|middle|right] [--duration-ms 300] [--window ID]
scryport scroll up|down|left|right [--count 1] [--at X,Y] [--window ID]
scryport scroll up|down|left|right --node ID [--count 1]
```

- `click --count 2` is a double click. The mouse button is held for `--hold-ms` (default 50) because some applications poll input once per frame and would miss a shorter click.
- `drag` presses at the start point, moves in small steps over `--duration-ms` (default 300), and releases at the end point.
- `scroll` counts wheel clicks. Without `--at` it scrolls at the current pointer position. `--window` on `scroll` requires `--at`.
- `click` also moves keyboard focus to the window under the pointer.
- `--node ID` (`move`, `click`, `scroll`; not `drag`) inputs at the centre of the `screen_bounds` of a node of the application's Debug Adapter (section 3.1). It cannot be combined with `X Y`, `--at` or `--window`, and the failures are `node_not_found`, `out_of_bounds`, `adapter_error`, `window_not_found` and the adapter errors (section 8).

Sample responses:

```json
{"ok":true,"session":"default","position":{"x":100,"y":100}}
{"ok":true,"session":"default","position":{"x":400,"y":300},"button":"left","count":1}
{"ok":true,"session":"default","from":{"x":100,"y":100},"to":{"x":200,"y":200},"button":"left","duration_ms":300}
{"ok":true,"session":"default","direction":"down","count":3,"position":{"x":400,"y":300}}
{"ok":true,"session":"default","position":{"x":400,"y":240},"button":"left","count":1,"node":{"id":"box-2","frame":7,"screen_bounds":{"x":340,"y":180,"width":120,"height":120}}}
```

`position`, `from` and `to` are always screen coordinates (after any `--window` offset). A point outside the screen returns `out_of_bounds` without sending anything. With `--node` the output gains a last key `node` (`id`, `frame`, `screen_bounds`); the last sample is `click --node box-2`.

### key

`scryport key COMBO [--hold-ms 50]` presses and releases a key or combination. Hold longer for continuous actions: `key w --hold-ms 500` holds W for half a second. See section 6 for the syntax.

```json
{"ok":true,"session":"default","key":"ctrl+s"}
```

### type

`scryport type TEXT` types printable ASCII text, one character at a time. It does not press Enter. `{"ok":true,"session":"default","typed":5}` where `typed` is the character count. Each character takes about 20 ms, so with the default `--timeout 5000` only about 250 characters fit; for longer text pass a larger `--timeout` (for example `--timeout 30000`) or split it into several `type` calls. If the timeout is hit, everything pressed is released and `timeout` is returned.

### dispatch

`scryport dispatch EVENTS` sends input events to the application through its Debug Adapter, not through X (section 3.1). `EVENTS` is one JSON object or an array of 1 to 64 objects with a `type` of `pointer_move`, `pointer_down`, `pointer_up`, `wheel`, `key_down`, `key_up` or `text` and the fields of that type. It needs an adapter that offers `Input.dispatchEvent` (`status` lists it in `adapter.methods`), else `method_not_supported`. Returns the frame in which the application received the events and how many it took: `{"ok":true,"session":"default","frame":15,"events":2}`. Quote the JSON for your shell.

### wait

```
scryport wait window [--title REGEX]
scryport wait stable [--quiet-ms 300] [--window ID] [--mask X,Y,W,H]...
scryport wait exit
scryport wait adapter
scryport wait frames [--count 3]
scryport wait log [--match REGEX] [--since SEQ] [--level debug|info|warn|error]
```

```json
{"ok":true,"session":"default","window":{"id":"0x400000","x":0,"y":0,"width":640,"height":480}}
{"ok":true,"session":"default","elapsed_ms":334}
{"ok":true,"session":"default","exit_code":3,"signal":null}
{"ok":true,"session":"default","adapter":{"state":"connected","reason":null,"protocol":1,"name":"scryport-odin","version":"0.1.0","app":{"name":"scryport-raylib-odin","version":"0.1.0"},"methods":["..."],"connected_at_ms":1796503867135}}
{"ok":true,"frame":186}
{"ok":true,"session":"default","entry":{"seq":2,"frame":7,"time_ms":1797008128285,"level":"info","message":"selected box-2"},"last_seq":2}
```

- `wait adapter` waits until the Debug Adapter is `connected` and returns its `adapter` object (the same as in `status`). It fails immediately when the adapter is `closed`, with `adapter_not_connected` (or `version_mismatch` when the adapter speaks a protocol version this scryport does not support), and returns `timeout` when the state is still `waiting` at the deadline (the application has no adapter, or has not started it yet).
- `wait frames` waits until the application has presented `--count` more frames (default 3, range 1 to 600) and returns the `frame` number it reached. The frame in which the adapter receives the request is not counted, so the wait is always at least `--count` frames long. It needs a connected adapter. Use it after input: afterwards the application's state, and the next screenshot, reflect that input (section 7).

- `wait stable --mask X,Y,W,H` ignores that rectangle when it decides whether the screen changed (repeatable). Use it for an area that keeps changing, such as an animation, so that the rest of the screen can still be waited on. With `--window`, the coordinates are relative to the top-left corner of the part of the window that is captured, which is the `origin` that `screenshot --window` reports (the window's own corner unless it hangs over the edge of the screen). Without `--mask`, the whole screen counts.

- `wait log` waits for the application's own log (section 3.1): it returns the oldest entry with a `seq` greater than `--since` (default 0), at or above `--level` (default `debug`), whose message matches the regular expression `--match` (any message when omitted). Entries already received count. It is `timeout` when none comes in time, `app_exited` if the application exits while waiting and `adapter_not_connected` if the adapter disconnects while the application lives. It does not need the application to be running when the entry is already there. It looks only at the entries still in the buffer (10,000, 8 MiB). An invalid regular expression is a `usage` error.

See section 7. `wait exit` is the only wait that also works after the application has exited.

### inspect

```
scryport inspect state [--pointer PTR] [--output PATH]
scryport inspect tree [--root ID] [--depth N] [--limit 200] [--type TYPE] [--label TEXT] [--output PATH]
scryport inspect node ID
scryport inspect metrics
scryport inspect frame [--output PATH]
scryport inspect log [--since SEQ] [--level debug|info|warn|error] [--tail 50]
```

These commands ask the application's Debug Adapter (section 3.1) and need it to be `connected`. `state`, `tree`, `node` and `metrics` print the adapter's answer after `"ok":true`, with no `session` key, and every such result has `frame`, the adapter's frame counter when it answered. `frame` and `log` are described at the end of this section and have a `session` key. The default `--timeout` is 5000.

`inspect state` returns `{"ok":true,"frame":N,"state":{...}}`. The content of `state` is defined by the application. `--pointer PTR` is an RFC 6901 JSON Pointer (empty, or starting with `/`, with `~1` for `/` and `~0` for `~`), and then only that part is returned as `state`, for example `--pointer /camera/yaw`. A pointer that does not exist in the state is a `usage` error (`details.pointer`, `details.frame`); print the whole state to see its shape.

`inspect tree` lists scene nodes in pre-order (a node comes before its children):

| Flag | Meaning |
| --- | --- |
| `--root ID` | Start at this node. The node itself is returned too. Default: the whole scene |
| `--depth N` | Levels below the start to return, at least 1. With `--root`, 1 is the root plus its direct children. Without `--root`, 1 is the top-level nodes. Default: unlimited. A node whose children were cut off by `--depth` has `child_count` |
| `--limit N` | At most N nodes, at least 1. Default 200. `truncated` is `true` when more nodes matched. Raise it, or narrow with the filters, rather than reading everything |
| `--type TYPE` | Only nodes whose `type` equals TYPE exactly |
| `--label TEXT` | Only nodes whose `label` contains TEXT (case-sensitive substring) |
| `--output PATH` | Write the whole result to the file and print only a summary (below) |

```json
{"ok":true,"frame":181,"nodes":[{"id":"cube-2","type":"graph_node","parent":null,"label":"gamma","visible":true,"bounds":{"x":401,"y":318,"width":93,"height":93},"props":{"position":[0.6,-0.75,-3.0],"selected":false},"screen_bounds":{"x":641,"y":418,"width":93,"height":93}}],"truncated":false}
```

Node fields: `id` (a string unique in the scene, stable while the object exists), `type`, `parent` (the id of the real parent, or `null`; a filter never adds the parent to the result), and optionally `label`, `visible` (drawn in this frame), `bounds`, `screen_bounds`, `child_count` and `props` (application-defined). A node without `bounds` has no position on screen (it is off screen or has no position): you cannot click it. The filters do not prune: a node that does not match is left out but its descendants are still examined.

`inspect node ID` returns `{"ok":true,"frame":N,"node":{...}}` with the same node fields. An unknown id is `node_not_found`.

`inspect metrics` returns `{"ok":true,"frame":N,"fps":59.8,"frame_time_ms":{"last":16.7,"avg":16.7,"max":21.3},"extra":{}}`, computed by the adapter from the intervals between its last 60 frames (about one second at 60 FPS). `extra` holds metrics the application defines.

`screen_bounds` is the node's `bounds` moved by the position of the main window, so it is in screen coordinates and can be passed to `click` as is. It is `null` when there is no main window. It is the only thing scryport adds to the adapter's answer (section 5).

`inspect frame` and `inspect log` are the commands of section 3.1 (the application's own frame and log). `inspect frame` returns `{"ok":true,"session":"default","path":"/work/frame.png","width":640,"height":480,"frame":11}`; `--output` must be a path in an existing directory, as for `screenshot`, and the file is a PNG of the window's own size. `inspect log` returns `{"ok":true,"session":"default","entries":[{"seq":2,"frame":7,"time_ms":1797008128285,"level":"info","message":"selected box-2"}],"last_seq":2,"missed":0,"truncated":false,"subscribed":true}`: `entries` are the matching entries, oldest first, at most `--tail` of the newest (1 to 10000, default 50), with a `dropped` count on an entry when the application's own queue overflowed just before it; `last_seq` is the newest `seq` in the buffer (0 when empty) and the value to pass as the next `--since`; `missed` counts entries after `--since` that the buffer had already dropped; `subscribed` is `false` when the adapter is no longer connected (the buffer is still readable). `inspect log` and `wait log` still work after the application has exited.

`--output PATH` (on `state` and `tree`) writes the complete result, exactly as it would have been printed, as one JSON line to the file, and prints only `{"ok":true,"path":"/abs/path","frame":N}`; `tree` adds `node_count` and `truncated`. The directory of PATH must exist, and the file is overwritten. Use it for big results so they do not fill your context, then read parts of the file with your usual tools. `--pointer` is applied before `--output`.

### compare

```
scryport compare EXPECTED ACTUAL [--threshold 0] [--max-diff-pixels 0] [--mask X,Y,W,H]... [--diff PATH]
```

Compares two PNG files (for example two screenshots). It does not use a session. A pixel differs when its largest channel difference is greater than `--threshold` (0 to 255); the images match when at most `--max-diff-pixels` pixels differ. The defaults demand identical images. Masked rectangles are not compared. `--diff PATH` writes an image of the differences (the directory must exist, and PATH must not be one of the two inputs: that is a `usage` error and nothing is written); it is written only when some pixel differs at all. Images of different sizes never match.

```json
{"ok":true,"expected":"/work/before.png","actual":"/work/before.png","width":800,"height":600,"diff_pixels":0,"max_delta":0,"bbox":null,"threshold":0,"max_diff_pixels":0,"diff":null}
{"ok":false,"error":{"code":"image_mismatch","message":"81 pixels differ (at most 0 allowed)","hint":"see where in the diff image: /work/diff.png","details":{"reason":"pixels","expected":"/work/before.png","actual":"/work/after.png","width":800,"height":600,"diff_pixels":81,"max_delta":225,"bbox":{"x":96,"y":96,"width":9,"height":9},"threshold":0,"max_diff_pixels":0,"diff":"/work/diff.png"}}}
```

A mismatch exits with 6. `bbox` is `{x, y, width, height}` in image pixels, which are screen coordinates for full-screen screenshots. For images of different sizes `details.reason` is `size` and `details` has `expected_size` and `actual_size`. A file that is missing or not a PNG is a `usage` error (exit 2).

### test

```
scryport test SCENARIO... [--baselines DIR] [--artifacts DIR] [--update-baselines] [--timeout 600000]
```

Runs scenario files (or every `*.json` in a directory, in name order), one scenario after another, each on its own session that is always stopped at the end. It does not touch other sessions. `--timeout` is the deadline for the whole run (default 600000). Logs, failing screenshots and `report.json` go to `--artifacts` (default `scryport-artifacts` in the current directory; its contents are replaced on every run). Baseline paths are resolved against `--baselines`, or against the scenario file's directory. `--update-baselines` writes the baselines that are missing or do not match; a baseline file that several steps or scenarios share is written once, and a later step that shows a different screen fails with `image_mismatch` (`details.reason` `baseline_conflict`). If a `test` receives SIGINT, SIGTERM or SIGHUP (Ctrl-C, a CI timeout, an MCP cancellation) it stops the session it was running, writes `report.json`, prints an `interrupted` result and then ends by that signal, so no session is left; only a second signal during that clean-up, or SIGKILL, can leave one (visual-testing.md section 4.5). Scenario paths and the default `--artifacts` are relative to the current directory, so use absolute paths when you are unsure where you are. The format is described in [visual-testing.md](./visual-testing.md).

```json
{"ok":true,"passed":1,"failed":0,"errors":0,"skipped":0,"updated":0,"elapsed_ms":1827,"artifacts":"/work/scryport-artifacts","report":"/work/scryport-artifacts/report.json","scenarios":[{"name":"echo-click","file":"/work/tests/visual/echo-click.json","status":"passed","steps":6,"elapsed_ms":1826,"updated":[],"artifacts":"/work/scryport-artifacts/echo-click","failure":null}]}
```

When a scenario does not pass, the same object is returned as `error.details` with `test_failed` (exit 6; a check did not hold) or `test_error` (exit 1; a scenario could not run to the end), and `scenarios[].failure` tells where. See section 8.

### version

`{"ok":true,"version":"0.1.0","protocol":1}`.

## 5. Coordinates

- Coordinates are pixels with the origin at the top-left of the screen. A full-screen screenshot (no `--window`) maps 1:1 to these coordinates: pixel (x, y) in the PNG is where `click x y` lands. Screenshots are never scaled.
- With `--window ID`, `move`, `click`, `drag` and `scroll --at` interpret coordinates relative to that window's top-left corner. `screenshot --window ID` crops to the window and reports its screen position in `origin`; to click something you see at pixel (px, py) of that crop, either use `click px py --window ID` or `click origin.x+px origin.y+py`.
- Windows are not necessarily at (0, 0) and not necessarily the size of the screen: the 800x600 screen above holds a 640x480 window. Read geometry from `windows` or the `launch` response.
- `inspect` results carry two rectangles per node. `bounds` is what the application reports, relative to the top-left corner of its window. `screen_bounds` is the same rectangle in screen coordinates (the window position added), so it matches full-screen screenshot pixels and is what `click X Y` takes: click `x + width/2`, `y + height/2`. Do not add the window offset yourself, and do not use `--window` with `screen_bounds`. A `bounds` value is only meaningful to `click --window ID`.
- A target outside the screen returns `out_of_bounds` with `details` `{x, y, screen:{width,height}}` (with `--node`, also `node`). A node that cannot take input at all (hidden, no position, no area) returns `out_of_bounds` with `details.reason` instead, and `details.node`.
- `dispatch` uses window coordinates, like `bounds`, and ignores where the window is on the screen.

## 6. Keys and text

`key` takes `modifier+modifier+key`:

- Modifiers: `ctrl`, `shift`, `alt`, `super` (case-insensitive).
- The final key is an X keysym name: `a`, `A`, `1`, `Return`, `Escape`, `Tab`, `BackSpace`, `Delete`, `space`, `Left`, `Right`, `Up`, `Down`, `Home`, `End`, `Page_Up`, `F1`...`F12`. Aliases `enter` and `esc` work. Names are case-sensitive for keysyms; modifiers are not.
- Examples: `ctrl+s`, `shift+Tab`, `alt+F4`, `ctrl+shift+z`, `Return`.
- An unknown name returns `unknown_key` and sends nothing.

`type` accepts only printable ASCII (0x20 to 0x7E). If any character is outside that range, nothing is typed and you get `unsupported_character` (with `details.index` and `details.codepoint`). Use `key Return` for a newline and `key Tab` for a tab. Typing goes to the focused window; `click` the target widget first if the application needs it.

## 7. Waiting

- `wait window [--title REGEX]` waits until a visible top-level window (whose title matches the regular expression, if given) exists. Use it with `launch --no-wait`, or for windows opened later (dialogs). Returns `timeout` if none appears.
- `wait stable [--quiet-ms 300] [--window ID] [--mask X,Y,W,H]...` waits until the screen (or one window) has not changed for `--quiet-ms`. Use it after input before taking a screenshot when the application is static. It never succeeds on an application that animates continuously (a game loop, a spinner): it returns `timeout` after `--timeout`. In that case do not retry it, unless the animation is confined to a known rectangle: `--mask` excludes that rectangle and the wait then succeeds.
- `wait adapter` waits until the application's Debug Adapter is connected (section 3.1). Run it once after `launch` before any `inspect`.
- `wait frames [--count 3]` waits until the application has presented `--count` more frames. It works on applications that animate continuously, because it counts frames, not changes. The adapter counts the frames after the one in which it received the request, so the application's state and the next screenshot reflect a click that has already returned once `wait frames` returns (the default of 3 was enough in every measurement, where the input took at most 2 frames to show; raise `--count` for an application that needs more frames to react, or when it sometimes drops frames).

Choose how to wait after an input:

1. The application has a Debug Adapter (`status` shows `adapter.state` `connected`): use `wait frames`, for static and animating applications alike.
2. No adapter and the application is static: use `wait stable`.
3. No adapter and the application animates continuously (so `wait stable` returns `timeout`): use the shell's `sleep` (for example `sleep 1`) and then take the screenshot. This is the only case for `sleep`.
- `wait exit` waits for the application to exit and returns `exit_code` (`null` when killed by a signal, then `signal` is the signal number).

## 8. Errors

On failure stdout is `{"ok":false,"error":{"code","message","hint"?,"details"?}}`. `hint` suggests the next step; `details` carries machine-readable data.

| error.code | exit | Meaning and what to do |
| --- | --- | --- |
| `usage` | 2 | Bad arguments. Read `message` and `scryport <command> --help`. |
| `out_of_bounds` | 2 | Coordinates outside the screen. Check `details.screen` and your coordinates. With `--node`, the node itself cannot take input: `details.reason` is `not_visible`, `no_bounds` or `empty_bounds`; pick another node or scroll it into view. |
| `unknown_key` | 2 | Key name not known. Use keysym names (section 6). |
| `unsupported_character` | 2 | `type` got a non-ASCII or control character. Use `key` for Return/Tab. |
| `session_not_found` | 3 | No session with this name. Run `launch`, or check `--session` / `SCRYPORT_SESSION`. |
| `session_exists` | 3 | `launch` on an existing session. Use `stop`, `--replace`, or another `--session`. |
| `timeout` | 4 | Deadline passed. For `launch` use a larger `--timeout` or `--no-wait` plus `wait window`; for `wait stable` use `wait frames` or `sleep` (section 7); for `inspect` and `wait frames` the application did not answer: it may be hung or not call the adapter's `poll`, so check `logs`; for `wait log` no matching entry came (look with `inspect log`); for `type` see section 4. After a `timeout` of `dispatch` the events may still reach the application: look at its state before you send them again. |
| `app_exited` | 5 | The application exited while you were waiting (during `launch`, a wait, or an `inspect` request). `details` has `exit_code`, `signal`, `stderr_tail`. For `launch` the session is gone; fix the app and relaunch. |
| `app_not_running` | 5 | The application has already exited; input, screenshot, inspect and wait commands cannot work. `details` has `exit_code`, `signal`, `stderr_tail`. Use `logs`/`status`, then `stop` and relaunch. |
| `adapter_not_connected` | 3 | `inspect` or `wait frames` without a connected Debug Adapter, or `wait adapter` on an adapter that closed. `details` has `state` and `reason`. Check `status`. If `waiting`, run `wait adapter` (the application may not embed an adapter; use screenshots instead). If `closed`, the adapter disconnected and does not reconnect: relaunch. |
| `method_not_supported` | 2 | The adapter does not implement that method (for example the application offers no scene, frame, log or input events). `details.method`; `status` lists `adapter.methods`. Use another command. |
| `node_not_found` | 1 | `inspect node`, `inspect tree --root` or `--node` got an id that does not exist (now). Ids can disappear between frames; list the tree again. |
| `adapter_error` | 1 | The adapter returned an error (`details` has its JSON-RPC `code` and `message`) or broke the protocol (`details.reason` is `protocol_error`, and the adapter is then `closed`). Special cases: `dispatch` where the application refused an event (`details.data.index` is its index); `inspect frame` with `details.reason` `invalid_frame` (the frame the application handed over is not valid); `--node` with `details.reason` `invalid_result` (the node's bounds are not numbers); `inspect log` and `wait log` when the adapter's answer to the log subscription was an error. Retry once; see `adapter.log` in the session directory (section 9). It is a bug in the application's adapter, not in your command. |
| `dependency_missing` | 1 | Xvfb (or a helper) not found. Install it or use `nix develop`. |
| `display_start_failed` | 1 | Xvfb did not start. `details.xvfb_log_tail` has its log. |
| `display_lost` | 1 | Xvfb died and the session was torn down. Relaunch. |
| `app_start_failed` | 1 | The command could not be started (not found, not executable). |
| `window_not_found` | 1 | Unknown or invisible `--window` id, or no main window. List ids with `windows`. |
| `version_mismatch` | 1 | CLI and supervisor binaries differ, or the Debug Adapter speaks a protocol version this scryport does not support (`details` has both versions). `stop` and relaunch with a matching binary or a rebuilt application. |
| `image_mismatch` | 6 | `compare` found the images different, or a scenario screenshot did not match its baseline. `details` has `diff_pixels`, `bbox` and `diff` (the diff image) or, for a missing baseline, `reason` `baseline_missing`. Look at `bbox`; if the change is intended, update the baseline, otherwise fix the application. |
| `expect_mismatch` | 6 | A scenario `expect` did not hold. `details.mismatches` lists each JSON Pointer with its `expected` and `actual` value. |
| `test_failed` | 6 | `test`: at least one scenario failed (a check did not hold) and none had an error. Read `error.details.scenarios[].failure`. |
| `interrupted` | 1 | `test` received SIGINT, SIGTERM or SIGHUP, stopped its session and printed this result (the message names the signal, `error.details` is the run's result object as for `test_failed`, and the scenario that was cut short has `failure.error.code` `interrupted` with `details.signal`). `test` then ends by that signal, so the exit status you see is the signal's (for example 143 for SIGTERM), not 1; the code is 1 only if it could not end that way. Run the scenarios again; see visual-testing.md section 4.5. |
| `test_error` | 1 | `test`: at least one scenario could not run to the end (launch failed, a step errored, the application exited, a screen never settled). Read `failure.error.code` of that scenario, and the logs copied to its artifacts directory. |
| `internal` | 1 | Unexpected failure. Retry once; include `message` in a bug report. |

Examples:

```json
{"ok":false,"error":{"code":"out_of_bounds","message":"point (5000, 5000) is outside the 800x600 screen","hint":"coordinates are screen pixels from the top-left; with --window they are relative to that window","details":{"x":5000,"y":5000,"screen":{"width":800,"height":600}}}}
{"ok":false,"error":{"code":"app_not_running","message":"the application is not running","hint":"check the log with: scryport logs","details":{"exit_code":3,"signal":null,"stderr_tail":"scryport-echo: exiting with 3"}}}
```

## 9. Sessions

- A session is named. The default is `default`; choose another with `--session NAME` or the `SCRYPORT_SESSION` environment variable (the flag wins). Sessions with different names run in parallel, each with its own display, and do not interfere. Pass the same `--session` to every command (or export `SCRYPORT_SESSION`).
- Files live in `$XDG_RUNTIME_DIR/scryport/<name>/` (or `/tmp/scryport-<uid>/<name>/`): `app.stdout.log`, `app.stderr.log`, `adapter.log` (every message exchanged with the Debug Adapter, for debugging an adapter), `shots/`, and so on. `launch` returns the directory as `session_dir`.
- When the application exits the session stays in the `exited` state so you can read `status` (exit code, signal) and `logs`. Input, `screenshot`, `resize`, `wait window` and `wait stable` then fail with `app_not_running`; `status`, `logs`, `windows`, `wait exit` and `stop` still work. Call `stop` to clean up.
- Always run `stop` when you are done: it terminates the application's process group (SIGTERM, then SIGKILL after 3 s), stops Xvfb and deletes the session directory, including screenshots saved without `--output`. `stop --all` stops every session.
- A session that receives no command for 30 minutes stops itself (`launch --idle-timeout SECONDS`; 0 disables).
- If a supervisor was killed, the next `scryport` command removes the stale session directory automatically; the application and Xvfb die with the supervisor.
- The application inherits your environment, with `DISPLAY`/`XAUTHORITY` pointed at the session and Wayland variables removed. It also receives `SCRYPORT_SESSION` and `SCRYPORT_SESSION_DIR`. Add more with `launch --env KEY=VALUE`.

## 10. Limitations

- Linux and X11 only. No Wayland, no GPU acceleration (software rendering), Vulkan is not supported.
- No window manager: no title bars, no window moving, no maximize. Use `resize`.
- `type` is ASCII only; no Unicode or IME input.
- One application per session. Run several sessions for several applications.
- Child processes that leave the application's process group (daemonizing grandchildren) are not terminated by `stop`.
- Continuously animating applications cannot be waited on with `wait stable`; use `wait frames` (with an adapter), `sleep`, or `--mask` when the animation stays inside a known rectangle.
- `compare` and `test` compare pixels exactly by default. An animation, a clock or a blinking cursor makes a screen differ every time: mask the area, or switch the animation off in the application, instead of loosening the comparison.
- A baseline is valid for the environment that produced it (same fonts, same Mesa and Xvfb, same screen size). Create baselines where you will run the tests; see [visual-testing.md](./visual-testing.md).
- Scenarios start the application, so run only scenarios you trust. Screenshots, baselines and artifacts contain whatever is on screen; check them for secrets before committing.
- `inspect` cannot change the application. The only way a Debug Adapter changes it is `dispatch`, which feeds events to the application's own input handling, and only when the application offers it. `--node` is `move`, `click` and `scroll` only: `drag` still takes coordinates, so use the `screen_bounds` of the nodes.
- At most one adapter per session. It connects once at startup and never reconnects.
- Adapter data is defined by the application. State fields and node props are whatever the application chose to report, scryport does not verify them, and `bounds` is only as correct as the application computes it. An adapter can be wrong or stale by a frame.
- `inspect`, `inspect frame` and `inspect log` show the application's internal state, its own rendering and its own log to anyone who can run them; applications must not put secrets in them.
- No video recording, clipboard access or multi-monitor support.

## 11. MCP

If your host speaks the Model Context Protocol, `scryport mcp` serves every command above as a tool (`launch`, `click`, `wait_frames`, `inspect_tree`, `dispatch`, `wait_log`, `test`, ... 30 in all), over stdio and one process per call. A tool takes the command's flags as named arguments (`hold_ms` for `--hold-ms`, `session` for `--session`), and its result is the same JSON this guide describes, with `isError` true exactly when `ok` is false. A successful `screenshot` or `inspect_frame` also returns the PNG as an image. Setup (for Claude Code: `claude mcp add scryport -- scryport mcp`, started where `Xvfb` is on the PATH), the tool list, cancellation and the protocol versions are in [mcp.md](./mcp.md); everything else in this guide applies unchanged.
