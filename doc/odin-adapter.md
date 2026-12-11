# Embedding the scryport Debug Adapter in an Odin application

This guide is for Odin developers who want `scryport inspect` and `scryport wait frames` to work with their application. The adapter is the Odin package `adapters/odin/scryport` of this repository. It speaks the [Debug Protocol](./debug-protocol.md) (version 1) and implements its six methods. Three more are optional and you switch them on in the `Config`: the frame the application rendered (section 3.5), input events (section 3.6) and the application's log (section 3.7). Agents that use the result should read [agent-guide.md](./agent-guide.md). Applications written in C, C++ or another language with a C foreign-function interface use the C adapter instead: see [c-adapter.md](./c-adapter.md).

The adapter is optional and inert outside scryport: it does nothing unless the application was started by `scryport launch`. It has no threads. The application calls `poll` once per frame, and everything (reading requests, running your callbacks, writing answers) happens inside that call.

The running example is `fixtures/raylib-odin/main.odin`, an Odin + raylib demo with five labelled cubes. It uses the six methods only: it does not set `capture`, `dispatch` or `log` (the design is in [phase5.md](./phase5.md) sections 3.2 and 8.2). raylib presents the frame (`EndDrawing`) before `poll` is called, and the contents of the OpenGL back buffer after presenting are undefined, so reading the default framebuffer in a `capture` callback would not reliably give the picture the user sees. The optional methods are covered by the package's unit tests and by the program of section 5.1, which was built and run against a real supervisor.

## 1. Getting the package

There is no package manager step. Copy the source into your project, or point the Odin compiler at this repository's `adapters/odin` directory with a collection:

```bash
odin build . -collection:scryport=/path/to/scryport/adapters/odin -out:my-app
```

Odin names the package `scryport` after its directory, so with the collection `scryport` you import it as:

```odin
import sp "scryport:scryport"
```

If you copy the directory `adapters/odin/scryport` into your own tree (for example to `vendor/scryport`), either import it by path (`import sp "vendor/scryport"`) or make its parent directory a collection as above. For a Nix build, include the adapter's directory in the derivation's source and pass the collection flag, as `flake.nix` does for `raylib-odin`:

```
odin build fixtures/raylib-odin -collection:scryport=adapters/odin -out:scryport-raylib-odin
```

The package was developed against the Odin version pinned by this repository's flake (dev-2026-11).

## 2. Where the three calls go

```odin
main :: proc() {
	rl.InitWindow(800, 600, "my-app")
	defer rl.CloseWindow()
	rl.SetTargetFPS(60)

	sp.init({app_name = "my-app", app_version = "0.1.0", state = &state, scene = build_scene})
	defer sp.shutdown()

	for !rl.WindowShouldClose() {
		update()
		rl.BeginDrawing()
		draw()
		rl.EndDrawing()
		sp.poll() // once per frame, after the frame was presented
	}
}
```

- `sp.init(cfg)` once, after the application is set up (the window exists, the state is initialised), from the thread that will call `poll`. It connects to the supervisor, once. If that fails, or `SCRYPORT_DEBUG_SOCKET` is not set, the adapter stays inert and every later call does nothing. There is no retry and no reconnection. Strings in the `Config` are copied.
- `sp.poll()` exactly once per frame, right after the frame was presented (after `EndDrawing` in raylib, after the buffer swap in other toolkits). Then the state and scene you report are the ones the user sees, and `wait frames` counts displayed frames. Calling it twice per frame or skipping it makes the frame counter count polls, not frames. `poll` never blocks: sockets are non-blocking and what cannot be written now is sent by the next call. It reads at most 1 MiB per call.
- `sp.shutdown()` once at exit (a `defer` is fine). It closes the socket and frees the adapter's memory. `poll` does nothing afterwards. It is safe to call when the adapter is inert.

The first `poll` answers the supervisor's handshake. Until then `scryport status` shows the adapter as `waiting`, so an application that is slow to reach its first frame is not an error: the agent runs `scryport wait adapter`.

## 3. The `Config`

```odin
Config :: struct {
	app_name:    string,
	app_version: string,
	state:       any,         // a pointer to your state
	scene:       Scene_Proc,  // proc(b: ^Scene_Builder)
	metrics:     Metrics_Proc, // proc(b: ^Metrics_Builder)
	capture:     Capture_Proc,  // proc(f: ^Frame_Builder) -> bool
	dispatch:    Dispatch_Proc, // proc(e: Event) -> bool
	log:         bool,
}
```

Everything except the names is optional. A method is offered (listed in `methods` and answered) only when you gave what it needs. A `Config` that sets none of the last three fields offers exactly the six methods of the table's first rows, so existing programs need no change:

| Method | Offered when |
| --- | --- |
| `Application.getInfo` | always |
| `Renderer.getMetrics` | always (`fps` and `frame_time_ms` come from the intervals between `poll` calls) |
| `Renderer.waitFrames` | always |
| `Runtime.getState` | `state` is a non-nil pointer |
| `Scene.getTree`, `Scene.getNode` | `scene` is set |
| `Renderer.captureFrame` | `capture` is set |
| `Input.dispatchEvent` | `dispatch` is set |
| `Log.subscribe` | `log` is `true` |

`app_name` and `app_version` appear in `status` as `app`. The adapter reports itself as name `scryport-odin`, version `0.1.0`.

### 3.1 State

`state = &my_state` must be a **pointer**, and the pointee must stay valid until `sp.shutdown()` (a package-level variable, or something you keep alive). The adapter reads through the pointer when a request arrives, inside `poll`, so it always sees the state at a frame boundary and you need no locking. A value that is not a pointer, or a nil pointer, means `Runtime.getState` is not offered.

The state is turned into JSON with `core:encoding/json`. Use structs, arrays, strings, numbers, booleans, slices, `Maybe(T)` (null when unset) and enums. Pointers inside the state, `rawptr`, procedures, `any`, `typeid` and matrices cannot be encoded: the request then fails with the JSON-RPC error `-32000` (CLI: `adapter_error`). The fixture's state:

```odin
State :: struct {
	camera:   struct { yaw, pitch, distance: f32 },
	selected: Maybe(string),
}
state: State
```

`scryport inspect state` prints it under `state`; `--pointer /camera/yaw` picks one value.

### 3.2 Scene

`scene` is called once per `Scene.getTree` or `Scene.getNode` request, inside `poll`. It describes the scene by calling `sp.node` for each node, in pre-order (a parent before its children). The request's filters (`root`, `depth`, `limit`, `type`, `label`) are applied by the adapter, not by you; nodes that do not match are never encoded. So you can describe the whole scene every time and let the adapter pick.

```odin
build_scene :: proc(b: ^sp.Scene_Builder) {
	for c in CUBES {
		bounds: Maybe(sp.Rect)
		if rect, on_screen := cube_bounds(c); on_screen {
			bounds = rect
		}
		props := Cube_Props{position = c.position, selected = is_selected(c)}
		if !sp.node(b, c.id, "graph_node", string(c.label), visible = bounds != nil, bounds = bounds, props = &props) {
			return
		}
	}
}
```

The signature:

```odin
node :: proc(
	b: ^Scene_Builder,
	id: string,
	type: string,
	label: Maybe(string) = nil,
	visible := true,
	bounds: Maybe(Rect) = nil,
	props: any = nil,
	children := -1,
) -> bool
```

- `id`: unique in the scene, and stable across frames for as long as the object exists (agents pass it to `inspect node`). `type`: the node kind, matched exactly by `--type`. `label`: a human-readable name, matched as a substring by `--label`; a node without a label never matches a label filter.
- `visible`: whether the node was drawn in this frame.
- `bounds`: the bounding rectangle drawn in this frame, `Rect{x, y, width, height}` in pixels (`i32`), origin at the top-left corner of the **window**, not the screen. scryport adds the window position and reports `screen_bounds`. Leave it `nil` for nodes with no position or that are off screen: agents cannot click such nodes.
- `props`: anything encodable, usually `&props` of a struct, or a value. It is encoded during the call, only for nodes that are returned, so it only has to stay valid until `node` returns (a local variable is fine).
- `children`: the number of direct children if you know it cheaply, else -1. It lets the adapter report `child_count` for nodes cut off by `--depth` without walking them.
- Return value: `false` means the request has been answered completely (the limit was reached, or the node asked for was found), so you may stop walking your scene. Returning early is an optimisation; continuing is always correct and the adapter ignores further calls.

### 3.3 Nesting and `skip_children`

For a tree, emit a node, then its children between `begin_children` and `end_children`. The nodes emitted until the matching `end_children` are the children of the node emitted last (their `parent` is its `id`). `skip_children` is true when the request needs nothing from the descendants of the node emitted last (they are too deep, or outside the requested root), so you can avoid walking a big subtree:

```odin
walk :: proc(b: ^sp.Scene_Builder, n: ^Item) -> bool {
	if !sp.node(b, n.id, "item", n.name, bounds = rect_of(n), children = len(n.kids)) {
		return false
	}
	if len(n.kids) > 0 && !sp.skip_children(b) {
		sp.begin_children(b)
		for &kid in n.kids {
			if !walk(b, &kid) {
				break
			}
		}
		sp.end_children(b)
	}
	return true
}
```

Always match every `begin_children` with an `end_children`, and call them right after the `node` they belong to. Calling `skip_children` is never required for correctness.

### 3.4 Metrics

`Renderer.getMetrics` reports `fps` and `frame_time_ms` on its own (`last`, `avg`, `max` over the most recent 60 frames). Set `metrics` to add application-defined numbers to the `extra` object:

```odin
extra_metrics :: proc(b: ^sp.Metrics_Builder) {
	sp.metric(b, "draw_calls", draw_calls)
	sp.metric(b, "visible_nodes", count_visible())
}
```

`metric(b, name, value)` takes any encodable value. It is encoded during the call. Without a `metrics` callback `extra` is `{}`. A value that cannot be encoded fails the request with `-32000`.

### 3.5 The frame: `capture` and `frame_rgba`

`scryport inspect frame` saves the frame the application itself rendered as a PNG. Set `capture` to a procedure that hands the pixels over. It is called inside `poll` when the request arrives, and it calls `frame_rgba` once:

```odin
frame_rgba :: proc(f: ^Frame_Builder, width, height: i32, pixels: []u8, stride := 0) -> bool
```

```odin
// Renderer.captureFrame: hand over the pixels of the frame that was just presented.
capture :: proc(f: ^sp.Frame_Builder) -> bool {
	return sp.frame_rgba(f, WIDTH, HEIGHT, pixels[:]) // stride 0: width * 4
}
```

(`WIDTH`, `HEIGHT` and `pixels` belong to the program of section 5.1, a made-up 280x44 framebuffer.)

- `pixels` holds RGBA8 rows, 4 bytes per pixel in the order R, G, B, A, the top row first. `stride` is the number of bytes from the start of one row to the start of the next; 0 means `width * 4`. It cannot be negative and must be at least `width * 4`, and `pixels` must hold `(height - 1) * stride + width * 4` bytes (a buffer that stores the bottom row first has to be flipped, or handed over row by row from a copy; the C adapter takes a negative stride, the Odin one does not). `pixels` has to stay valid only during the call.
- `frame_rgba` writes the file during the call (the supervisor names it; the adapter creates it with mode 0600 and never overwrites an existing file or follows a symbolic link) and returns `true`. Called outside a capture callback it returns `false` and does nothing else. Inside one it returns `false` and fails the request when called a second time in the same request (the first file is removed too), with a `width` or `height` below 1, with more than 2^26 pixels (67,108,864), with a `stride` or a `pixels` slice that is too small, with nil or empty `pixels`, or when the file cannot be written. A callback that returns `true` after a failed `frame_rgba` still fails the request, and one that returns `true` without calling it fails with "the application failed to produce a frame".
- The request fails as an `adapter_error` with one of: "the application failed to produce a frame" (the procedure returned `false`, no successful call, or nil pixels), "the frame is too large", "the frame size is invalid" (also: a `stride` below `width * 4`, a `pixels` slice that is too short), "the frame could not be written: <reason>" (`<reason>` is the `strerror` text; an existing file or symbolic link gives "File exists", and the adapter never removes a file it did not create). A file that was started is removed again when the request fails.
- The write happens inside `poll`: 1.2 MB at 640x480, 8.3 MB at 1920x1080, a few milliseconds into the RAM-backed session directory, and only when an agent asks for a frame.
- Give it what you rendered. For OpenGL, read your own render target (a framebuffer object you rendered into, or a software framebuffer), not the default framebuffer after the buffer swap, where the contents are undefined. If you read a window with X calls (`XGetImage` and the like), the window has to be fully on the screen, or the call fails (`BadMatch`) and Xlib's default error handler ends the program.

### 3.6 Input events: `dispatch`

`scryport dispatch` hands input events to the application's own input handling without X, which is useful when a key is not on the X keyboard layout or the pointer must not move. Set `dispatch` to a procedure that takes one event and feeds it into the same code your real input reaches. It is called inside `poll`, once per event, in order:

```odin
Event_Type :: enum { Pointer_Move, Pointer_Down, Pointer_Up, Wheel, Key_Down, Key_Up, Text }
Mouse_Button :: enum { None, Left, Middle, Right }
Event :: struct {
	type:   Event_Type,
	x, y:   i32,    // pointer and wheel events: window pixels, origin at the top-left corner
	button: Mouse_Button, // Pointer_Down, Pointer_Up
	dx, dy: i32,    // Wheel: steps, dy > 0 is down, dx > 0 is right
	key:    string, // Key_Down, Key_Up: an X keysym name; valid during the call
	text:   string, // Text: UTF-8; valid during the call
}
```

Fields that a type does not use are zero. The procedure returns `true` when the application handled the event and `false` when it did not. This one (from the program of section 5.1) handles a left click on a button and the Escape key, and refuses everything else:

```odin
// Input.dispatchEvent: feed one event into the code the real input would reach.
dispatch :: proc(e: sp.Event) -> bool {
	#partial switch e.type {
	case .Pointer_Down:
		if e.button != .Left {
			return false // only the left button is handled: the request fails at this event's index
		}
		for &button in buttons {
			r := button.rect
			if e.x >= r.x && e.x < r.x + r.width && e.y >= r.y && e.y < r.y + r.height {
				button.pushed = true
				state.last_action = button.label
				sp.log(.Info, fmt.tprintf("pushed %s", button.label))
			}
		}
		return true
	case .Pointer_Move, .Pointer_Up:
		return true
	case .Key_Down:
		if e.key == "Escape" {
			for &button in buttons {
				button.pushed = false
			}
			sp.log(.Warn, "all buttons released")
			return true
		}
	}
	return false // wheel, text and the other keys are not handled
}
```

- The adapter checks the shape of every event before it delivers the first (the JSON types, the int32 range of the numbers, the button names, a non-empty `key`, no NUL byte in `key` or `text`, 1 to 64 events). A request with a bad event delivers nothing and gets `-32602` ("event 2: 'button' must be left, middle or right", ...). `scryport dispatch` has already checked the same things, and the ranges and key names, so this is a second line of defence for other clients.
- When your procedure returns `false` for an event, the adapter stops. The earlier events stay delivered, the later ones are not delivered, and the request fails with the message "the application did not handle event <i> (<type>)" and `"data": {"index": i}` (`scryport dispatch` shows it as `adapter_error`, `details.data.index`). Return `true` for every event you accept, also one that changes nothing, such as `Pointer_Up`.
- `key` and `text` are slices of the request the adapter parsed and are valid only until your procedure returns. Clone them (`strings.clone`) if you keep them.
- Your procedure runs in the frame, inside `poll`, with your `context`. Most applications change their state in it and draw the result in the next frame, so agents follow a `dispatch` with `scryport wait frames`.

### 3.7 The log: `log` and `sp.log`

Set `log = true` in the `Config` and call `sp.log` wherever your application logs. `scryport inspect log` and `scryport wait log` then show the entries, numbered, also after the application exited:

```odin
Log_Level :: enum { Debug, Info, Warn, Error }
log :: proc(level: Log_Level, message: string)
```

```odin
sp.log(.Info, "counter started")
sp.log(.Info, fmt.tprintf("pushed %s", button.label))
```

- Call it after `sp.init`, from the thread that calls `sp.poll`, at any time, also from inside a callback. `message` is copied, so a `tprintf` string is fine. A `level` outside the enum is taken as `Info`.
- It does nothing when `log` is `false` in the `Config` and when the adapter is not connected (`SCRYPORT_DEBUG_SOCKET` was not set, or the connection failed or ended), so an application started outside scryport collects nothing and the call is cheap to leave in.
- Entries wait in a queue of at most 1,000 until `sp.poll` sends them, at most 256 per call and none while 1 MiB or more of earlier output is still unsent (checked before each entry), so a burst cannot end the connection. When the queue is full the new entry is dropped, and the number of dropped entries is sent with the next entry that is queued (as `dropped`). Entries logged before the supervisor subscribes are kept and sent after it has. A message of more than 65,536 bytes is cut at a character boundary and ends with `…`. Invalid UTF-8 is replaced with U+FFFD.
- The entry's `frame` is the number of `poll` calls so far, 0 before the first one. An entry reaches the supervisor in the `poll` after the call (the same `poll`, when it is made from a callback), so an agent that reads the log right after an action can be a moment early: `scryport wait log --since N --match REGEX` is the reliable way to wait for an entry.

## 4. What the methods return

| Method | CLI | Result |
| --- | --- | --- |
| `Application.getInfo` | `status`, `wait adapter` | `protocol`, adapter name and version, your app name and version, `methods`. Answered in the first `poll` |
| `Runtime.getState` | `inspect state` | `{"frame": N, "state": <your state>}` |
| `Scene.getTree` | `inspect tree` | `{"frame": N, "nodes": [...], "truncated": bool}`. Each node: `id`, `type`, `parent` (the real parent or `null`), and `label`, `visible`, `bounds`, `child_count`, `props` when present |
| `Scene.getNode` | `inspect node ID` | `{"frame": N, "node": {...}}`; an unknown id is error `-32001` (`node_not_found`) |
| `Renderer.getMetrics` | `inspect metrics` | `{"frame": N, "fps", "frame_time_ms": {"last","avg","max"}, "extra": {...}}` |
| `Renderer.waitFrames` | `wait frames` | `{"frame": M}` after `count` further polls |
| `Renderer.captureFrame` | `inspect frame` | `{"frame": N, "width", "height", "format": "rgba8"}`; the pixels are in the file the supervisor named (section 3.5), which it turns into a PNG |
| `Input.dispatchEvent` | `dispatch` | `{"frame": N, "events": K}` after the events were delivered (section 3.6) |
| `Log.subscribe` | `inspect log`, `wait log` | `{"frame": N}`; then the entries follow as `Log.entryAdded` notifications (section 3.7) |

`frame` is the number of `poll` calls so far, counting from 1. For `waitFrames` with `count` N, a request read in poll k is answered in poll k+N: the reading poll is not counted. Requests with bad parameters get `-32602` (for example "'path' must be a string", "'path' must not contain a NUL byte", "'events' must be an array of 1 to 64 events"); unknown methods, and the optional ones you did not switch on, `-32601` (the commands then report `method_not_supported`).

Details that matter:

- With `--root ID` the root node itself is part of the result. Filters apply to it like to any node.
- `limit` and `truncated` are decided during the walk: the adapter stops as soon as one more match is known, so a huge scene does not cost a huge request.
- The message cap is 16 MiB. A longer incoming line (a malformed request) closes the connection. A response that would be longer is not sent: the same request id gets the error `-32000` with the message "result exceeds the 16 MiB message limit" (CLI: `adapter_error`), and the connection stays open. Lower `--limit` or shrink `props`. As a size guide, a node with a small `props` struct encodes to about 200 bytes, so the CLI default of `--limit 200` is about 40 KB.

## 5. A complete small example

This is a whole program without a window toolkit: a counter and three buttons in a made-up UI, with a loop that stands in for a frame loop. The `sleep` models a 60 FPS frame; with a real toolkit you would call `sp.poll()` after presenting the frame.

```odin
package main

import "core:time"
import sp "scryport:scryport"

Button :: struct {
	id:     string,
	label:  string,
	rect:   sp.Rect,
	pushed: bool,
}

State :: struct {
	frame_count: int,
	last_action: Maybe(string),
}

buttons := [?]Button {
	{"button-0", "open", {10, 10, 80, 24}, false},
	{"button-1", "save", {100, 10, 80, 24}, false},
	{"button-2", "quit", {190, 10, 80, 24}, false},
}
state: State // package level: it stays valid until sp.shutdown

build_scene :: proc(b: ^sp.Scene_Builder) {
	for &button in buttons {
		// props is encoded inside the call, so a pointer to a loop variable is fine.
		if !sp.node(b, button.id, "button", button.label, bounds = button.rect, props = &button.pushed) {
			return
		}
	}
}

extra_metrics :: proc(b: ^sp.Metrics_Builder) {
	sp.metric(b, "buttons", len(buttons))
}

main :: proc() {
	sp.init({
		app_name    = "counter",
		app_version = "0.1.0",
		state       = &state,
		scene       = build_scene,
		metrics     = extra_metrics,
	})
	defer sp.shutdown()

	for state.frame_count < 100000 {
		state.frame_count += 1
		// ... handle input, update `buttons`, draw ...
		time.sleep(16 * time.Millisecond)
		sp.poll()
	}
}
```

Build it and look at it from the shell:

```bash
odin build . -collection:scryport=/path/to/scryport/adapters/odin -out:counter
scryport launch --no-wait -- ./counter   # this sketch has no window, so do not wait for one
scryport wait adapter
scryport inspect tree --type button
scryport inspect state --pointer /frame_count
scryport stop
```

For a graphical application the commands are the same, without `--no-wait`.

### 5.1 The same program with the optional methods

`counter` with a `pixels: [WIDTH * HEIGHT * 4]u8` (a made-up 280x44 framebuffer that a `draw` procedure fills once per frame: a button is grey, and red once it was pushed), the `capture` and `dispatch` procedures of sections 3.5 and 3.6 and `capture = capture, dispatch = dispatch, log = true` in the `Config` was built with `odin build . -collection:scryport=/path/to/scryport/adapters/odin -vet` and run (with `-define:SCRYPORT_ADAPTER=false` it builds as well, and `grep -c SCRYPORT_DEBUG_SOCKET` prints 0 for it and 1 for the adapter build). Pushing the button `save` with the left button (a point inside its rectangle, window pixels), then with the right button, which `dispatch` refuses, and releasing everything with Escape:

```
$ scryport launch --no-wait -- ./counter
$ scryport inspect frame --output counter.png
{"ok":true,"session":"default","path":"/work/counter.png","width":280,"height":44,"frame":2}
$ scryport dispatch '{"type":"pointer_down","x":120,"y":20,"button":"left"}'
{"ok":true,"session":"default","frame":3,"events":1}
$ scryport dispatch '{"type":"pointer_down","x":120,"y":20,"button":"right"}'
{"ok":false,"error":{"code":"adapter_error","message":"the Debug Adapter returned an error: the application did not handle event 0 (pointer_down)","details":{"code":-32000,"message":"the application did not handle event 0 (pointer_down)","data":{"index":0}}}}
[exit=1]
$ scryport dispatch '{"type":"key_down","key":"Escape"}'
{"ok":true,"session":"default","frame":5,"events":1}
$ scryport wait log --since 1 --match 'all buttons released'
{"ok":true,"session":"default","entry":{"seq":3,"frame":5,"time_ms":1797008376716,"level":"warn","message":"all buttons released"},"last_seq":3}
$ scryport inspect log
{"ok":true,"session":"default","entries":[{"seq":1,"frame":0,"time_ms":1797008376667,"level":"info","message":"counter started"},{"seq":2,"frame":3,"time_ms":1797008376683,"level":"info","message":"pushed save"},{"seq":3,"frame":5,"time_ms":1797008376716,"level":"warn","message":"all buttons released"}],"last_seq":3,"missed":0,"truncated":false,"subscribed":true}
$ scryport inspect state
{"ok":true,"frame":6,"state":{"frame_count":6,"last_action":"save"}}
```

This run is the only end-to-end run of the Odin adapter's optional methods against a real supervisor; the repository's automated tests cover them with the package's unit tests (`adapters/odin/scryport/scryport_test.odin`, run by `nix flake check`), and the C adapter's methods with the C fixture.

## 6. Enabling and disabling

The adapter is on by default. The constant `SCRYPORT_ADAPTER` is a compile-time `#config`:

| Build | Result |
| --- | --- |
| default (`SCRYPORT_ADAPTER` true) | The adapter is compiled in. It connects only when `SCRYPORT_DEBUG_SOCKET` is set. |
| `-define:SCRYPORT_ADAPTER=false` | Every procedure is empty. The socket code is not compiled in, and the string `SCRYPORT_DEBUG_SOCKET` is not in the executable. `node` and `skip_children` return `false` and `true` respectively, `frame_rgba` returns `false` and `log` does nothing (the `capture` and `dispatch` procedures are never called). Use it for release builds. |

The default is `true`, not tied to `-debug`: a build without `-debug`, which is how most Nix and release builds run, would silently lose the adapter otherwise. The fixture is built both ways: `nix build .#raylib-odin` (adapter in) and `nix build .#raylib-odin-noadapter` (adapter compiled out). To check a binary, `strings -a <elf> | grep SCRYPORT_DEBUG_SOCKET` prints the name in an adapter build and nothing in a disabled one.

Because Odin does not allow `import` inside `when`, the package's imports stay at file level in the disabled build. They are unused there; the package keeps `-vet` clean by referencing them, and no socket code is compiled.

### Behaviour without `SCRYPORT_DEBUG_SOCKET`

When the environment variable is unset or empty (the application was started outside scryport), `init` does nothing: it creates no socket, `poll` and `shutdown` return at once, and the callbacks are never called. You can leave the three calls in production code that is built with the adapter, and the cost is one environment lookup at start-up.

## 7. Imports and allocators

The package imports only the standard collections: `core:sys/posix` (the Unix socket), `core:encoding/json` (JSON encoding), `base:runtime` and `core:c` (types and type information), `core:reflect` (dereferencing the pointers you pass, because `json.marshal` does not follow pointers), and `core:strings`, `core:mem/virtual`, `core:time` and `core:unicode/utf8` for buffers, per-poll memory, frame timing and UTF-8 checks. There is no dependency outside the Odin distribution. Linux is the supported platform.

Allocators:

- The adapter never uses your `context.allocator` or `context.temp_allocator` for its own data, and never frees or resets them. Persistent buffers come from `runtime.heap_allocator()`, and the memory of one `poll` comes from a private growing arena that is reset at the end of that `poll`. Your `free_all(context.temp_allocator)` calls are not disturbed and the adapter does not expect any.
- The optional methods follow the same rule: the file of `capture` and the queue of the log live in the adapter's own memory (the file in the session directory), the file path, the message of a failed capture and the `key` and `text` of an `Event` in the per-`poll` arena. Your `context.temp_allocator` is never touched, so a `tprintf` in your `dispatch` procedure is yours to free as usual.
- Your callbacks run inside `poll` with your `context`. Allocations you make there (for example a temporary string for `label`) are yours to manage as usual. The strings you pass to `node` are copied (only for nodes that are returned), so they only have to live until `node` returns.
- Strings in the output are valid UTF-8: invalid bytes in an `id`, `type` or `label` become U+FFFD. State, props or metrics that encode to invalid UTF-8 fail the request with `-32000`.

Behaviour on trouble: a failed connect, a disconnect, a malformed incoming line over the cap, or a backlog of 64 MiB of unsent data makes the adapter inert for the rest of the run. The application keeps running unaffected. Sends use `MSG_NOSIGNAL`, so a stopped supervisor cannot kill the application with `SIGPIPE`, and the socket is close-on-exec.

## 8. Security: what you expose is your responsibility

`scryport inspect` returns whatever your `state`, `props` and `metrics` encode, to anyone who can run it for the session. The socket is private to the user (`0600`, in a `0700` session directory, with a uid check), and the adapter is inert outside scryport, but scryport does not filter what you report. Do not put secrets in them: tokens, passwords, keys, personal data, the contents of private documents. Report identifiers and flags rather than payloads. For production builds, compile the adapter out with `-define:SCRYPORT_ADAPTER=false`.

The same holds for the frame, the log and the input: `inspect frame` returns what your `capture` procedure hands over, and `inspect log` what you pass to `sp.log`, to anyone who can run them for the session. The reverse also holds: the adapter treats the supervisor's messages as input to validate (size cap, JSON syntax, parameter types) and never executes anything on request. It cannot change your state or call your code except through what you gave it: the `scene`, `metrics` callbacks, the encoding of the `state` pointer and, if you set them, `capture` (read-only) and `dispatch`. `dispatch` is the one door that changes the application: an agent that can run `scryport dispatch` can feed it events, as it can already through X with `scryport click` and `scryport key`. Leave `capture`, `dispatch` and `log` unset in builds that you ship, or compile the adapter out.

## 9. Troubleshooting

Start with `scryport status`: the `adapter` object tells you what the supervisor sees.

| Symptom | Likely cause |
| --- | --- |
| `adapter.state` stays `waiting`, `wait adapter` returns `timeout` | `sp.init` was never reached or `sp.poll` is never called (the handshake is answered inside the first `poll`); the build used `-define:SCRYPORT_ADAPTER=false`; the application did not get the environment (started without `scryport launch`, or your own code clears it) |
| `adapter.state` is `closed`, `reason` `disconnected` | The adapter gave up (write backlog over 64 MiB, an incoming line over 16 MiB) or the application closed it with `sp.shutdown()`. The adapter does not reconnect: relaunch |
| `closed`, `reason` `protocol_error` | The adapter wrote something that is not valid protocol (an encoding bug, or a mismatched copy of the package) |
| `closed`, `reason` `version_mismatch` | The adapter reports a protocol version this scryport does not support. Update scryport or the adapter package |
| `inspect` returns `method_not_supported` | You did not give that method what it needs (section 3). `status` lists `adapter.methods` |
| `inspect frame`, `dispatch`, `inspect log` or `wait log` returns `method_not_supported` | `capture`, `dispatch` or `log` is not set in the `Config` (sections 3.5 to 3.7), or the program was built with `-define:SCRYPORT_ADAPTER=false` |
| `inspect frame` is `adapter_error`: "the application failed to produce a frame" | The `capture` procedure returned `false`, or returned `true` without a successful `frame_rgba` call (a call that returned `false` counts), or `pixels` was nil |
| `inspect frame` is `adapter_error`: "the frame size is invalid" or "the frame is too large" | A width or height below 1, a `stride` smaller than `width * 4`, a `pixels` slice shorter than `(height - 1) * stride + width * 4`, or more than 2^26 pixels |
| `inspect frame` is `adapter_error` with `details.reason` `invalid_frame` | The adapter's answer and the file disagree: something else wrote to or removed the file in the session directory, or the package is a mismatched copy. The message says which check failed, and `adapter.log` shows the exchange |
| `dispatch` is `adapter_error`: "the application did not handle event <i> (<type>)" | The `dispatch` procedure returned `false` for that event (`details.data.index`). The earlier events were delivered. Return `true` for events you accept, also those that change nothing |
| `inspect log` is empty, or lacks the start-up entries, with `subscribed` true | The entries were logged before `sp.init`, or `log` is `false`, or they have not arrived yet (they travel in `sp.poll`: use `wait log`) |
| `inspect log` shows `dropped` or `missed` | `dropped`: the application logged more than the adapter's queue of 1,000 between two polls. `missed`: the supervisor's buffer (10,000 entries, 8 MiB) pushed old entries out |
| `inspect` returns `timeout` | The application is not calling `poll` (blocked, hung, or the main loop does not reach it) |
| `adapter_error` with code `-32000` | A state, props or metric value cannot be encoded: pointers inside the state, `rawptr`, procedures, `any`, or invalid UTF-8. Use plain data. Or, with the message "result exceeds the 16 MiB message limit", the response was too large: lower `--limit` or shrink `props` |
| `inspect tree` returns no nodes | Nothing matched the filters, or `scene` is built with `bounds = nil` everywhere. Run it without filters |
| Nodes found but `click` at their centre misses | `bounds` are not in window pixels, or computed before the frame was drawn, or the window is not where the CLI thinks. Check `screen_bounds` against a screenshot |
| Frame hitches while inspecting | A huge `--limit`, a large scene without `skip_children`, or large `props`. Keep `props` small; the adapter encodes only returned nodes |

`adapter.log` in the session directory (its path is under `session_dir` in the `launch` and `status` output) records every message exchanged with the adapter in both directions (each cut at 4 KiB, the file at 16 MiB) and the connection events: connect, handshake, close and why, and responses dropped because the CLI had given up. Read it with `cat` to see exactly what your adapter sent. If the file does not exist or has no connection line, the adapter never reached the supervisor: look at the first row of the table.
