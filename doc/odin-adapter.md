# Embedding the scryport Debug Adapter in an Odin application

This guide is for Odin developers who want `scryport inspect` and `scryport wait frames` to work with their application. The adapter is the Odin package `adapters/odin/scryport` of this repository. It speaks the [Debug Protocol](./debug-protocol.md) (version 1) and implements all six of its methods. Agents that use the result should read [agent-guide.md](./agent-guide.md). Applications written in C, C++ or another language with a C foreign-function interface use the C adapter instead: see [c-adapter.md](./c-adapter.md).

The adapter is optional and inert outside scryport: it does nothing unless the application was started by `scryport launch`. It has no threads. The application calls `poll` once per frame, and everything (reading requests, running your callbacks, writing answers) happens inside that call.

The running example is `fixtures/raylib-odin/main.odin`, an Odin + raylib demo with five labelled cubes.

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
}
```

Everything except the names is optional. A method is offered (listed in `methods` and answered) only when you gave what it needs:

| Method | Offered when |
| --- | --- |
| `Application.getInfo` | always |
| `Renderer.getMetrics` | always (`fps` and `frame_time_ms` come from the intervals between `poll` calls) |
| `Renderer.waitFrames` | always |
| `Runtime.getState` | `state` is a non-nil pointer |
| `Scene.getTree`, `Scene.getNode` | `scene` is set |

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

## 4. What the methods return

| Method | CLI | Result |
| --- | --- | --- |
| `Application.getInfo` | `status`, `wait adapter` | `protocol`, adapter name and version, your app name and version, `methods`. Answered in the first `poll` |
| `Runtime.getState` | `inspect state` | `{"frame": N, "state": <your state>}` |
| `Scene.getTree` | `inspect tree` | `{"frame": N, "nodes": [...], "truncated": bool}`. Each node: `id`, `type`, `parent` (the real parent or `null`), and `label`, `visible`, `bounds`, `child_count`, `props` when present |
| `Scene.getNode` | `inspect node ID` | `{"frame": N, "node": {...}}`; an unknown id is error `-32001` (`node_not_found`) |
| `Renderer.getMetrics` | `inspect metrics` | `{"frame": N, "fps", "frame_time_ms": {"last","avg","max"}, "extra": {...}}` |
| `Renderer.waitFrames` | `wait frames` | `{"frame": M}` after `count` further polls |

`frame` is the number of `poll` calls so far, counting from 1. For `waitFrames` with `count` N, a request read in poll k is answered in poll k+N: the reading poll is not counted. Requests with bad parameters get `-32602`; unknown methods `-32601`.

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

## 6. Enabling and disabling

The adapter is on by default. The constant `SCRYPORT_ADAPTER` is a compile-time `#config`:

| Build | Result |
| --- | --- |
| default (`SCRYPORT_ADAPTER` true) | The adapter is compiled in. It connects only when `SCRYPORT_DEBUG_SOCKET` is set. |
| `-define:SCRYPORT_ADAPTER=false` | Every procedure is empty. The socket code is not compiled in, and the string `SCRYPORT_DEBUG_SOCKET` is not in the executable. `node` and `skip_children` return `false` and `true` respectively. Use it for release builds. |

The default is `true`, not tied to `-debug`: a build without `-debug`, which is how most Nix and release builds run, would silently lose the adapter otherwise. The fixture is built both ways: `nix build .#raylib-odin` (adapter in) and `nix build .#raylib-odin-noadapter` (adapter compiled out). To check a binary, `strings -a <elf> | grep SCRYPORT_DEBUG_SOCKET` prints the name in an adapter build and nothing in a disabled one.

Because Odin does not allow `import` inside `when`, the package's imports stay at file level in the disabled build. They are unused there; the package keeps `-vet` clean by referencing them, and no socket code is compiled.

### Behaviour without `SCRYPORT_DEBUG_SOCKET`

When the environment variable is unset or empty (the application was started outside scryport), `init` does nothing: it creates no socket, `poll` and `shutdown` return at once, and the callbacks are never called. You can leave the three calls in production code that is built with the adapter, and the cost is one environment lookup at start-up.

## 7. Imports and allocators

The package imports only the standard collections: `core:sys/posix` (the Unix socket), `core:encoding/json` (JSON encoding), `base:runtime` and `core:c` (types and type information), `core:reflect` (dereferencing the pointers you pass, because `json.marshal` does not follow pointers), and `core:strings`, `core:mem/virtual`, `core:time` and `core:unicode/utf8` for buffers, per-poll memory, frame timing and UTF-8 checks. There is no dependency outside the Odin distribution. Linux is the supported platform.

Allocators:

- The adapter never uses your `context.allocator` or `context.temp_allocator` for its own data, and never frees or resets them. Persistent buffers come from `runtime.heap_allocator()`, and the memory of one `poll` comes from a private growing arena that is reset at the end of that `poll`. Your `free_all(context.temp_allocator)` calls are not disturbed and the adapter does not expect any.
- Your callbacks run inside `poll` with your `context`. Allocations you make there (for example a temporary string for `label`) are yours to manage as usual. The strings you pass to `node` are copied (only for nodes that are returned), so they only have to live until `node` returns.
- Strings in the output are valid UTF-8: invalid bytes in an `id`, `type` or `label` become U+FFFD. State, props or metrics that encode to invalid UTF-8 fail the request with `-32000`.

Behaviour on trouble: a failed connect, a disconnect, a malformed incoming line over the cap, or a backlog of 64 MiB of unsent data makes the adapter inert for the rest of the run. The application keeps running unaffected. Sends use `MSG_NOSIGNAL`, so a stopped supervisor cannot kill the application with `SIGPIPE`, and the socket is close-on-exec.

## 8. Security: what you expose is your responsibility

`scryport inspect` returns whatever your `state`, `props` and `metrics` encode, to anyone who can run it for the session. The socket is private to the user (`0600`, in a `0700` session directory, with a uid check), and the adapter is inert outside scryport, but scryport does not filter what you report. Do not put secrets in them: tokens, passwords, keys, personal data, the contents of private documents. Report identifiers and flags rather than payloads. For production builds, compile the adapter out with `-define:SCRYPORT_ADAPTER=false`.

The reverse also holds: the adapter treats the supervisor's messages as input to validate (size cap, JSON syntax, parameter types) and never executes anything on request. It is read-only. It cannot change your state, send input or call your code except the `scene`, `metrics` callbacks and the encoding of the `state` pointer.

## 9. Troubleshooting

Start with `scryport status`: the `adapter` object tells you what the supervisor sees.

| Symptom | Likely cause |
| --- | --- |
| `adapter.state` stays `waiting`, `wait adapter` returns `timeout` | `sp.init` was never reached or `sp.poll` is never called (the handshake is answered inside the first `poll`); the build used `-define:SCRYPORT_ADAPTER=false`; the application did not get the environment (started without `scryport launch`, or your own code clears it) |
| `adapter.state` is `closed`, `reason` `disconnected` | The adapter gave up (write backlog over 64 MiB, an incoming line over 16 MiB) or the application closed it with `sp.shutdown()`. The adapter does not reconnect: relaunch |
| `closed`, `reason` `protocol_error` | The adapter wrote something that is not valid protocol (an encoding bug, or a mismatched copy of the package) |
| `closed`, `reason` `version_mismatch` | The adapter reports a protocol version this scryport does not support. Update scryport or the adapter package |
| `inspect` returns `method_not_supported` | You did not give that method what it needs (section 3). `status` lists `adapter.methods` |
| `inspect` returns `timeout` | The application is not calling `poll` (blocked, hung, or the main loop does not reach it) |
| `adapter_error` with code `-32000` | A state, props or metric value cannot be encoded: pointers inside the state, `rawptr`, procedures, `any`, or invalid UTF-8. Use plain data. Or, with the message "result exceeds the 16 MiB message limit", the response was too large: lower `--limit` or shrink `props` |
| `inspect tree` returns no nodes | Nothing matched the filters, or `scene` is built with `bounds = nil` everywhere. Run it without filters |
| Nodes found but `click` at their centre misses | `bounds` are not in window pixels, or computed before the frame was drawn, or the window is not where the CLI thinks. Check `screen_bounds` against a screenshot |
| Frame hitches while inspecting | A huge `--limit`, a large scene without `skip_children`, or large `props`. Keep `props` small; the adapter encodes only returned nodes |

`adapter.log` in the session directory (its path is under `session_dir` in the `launch` and `status` output) records every message exchanged with the adapter in both directions (each cut at 4 KiB, the file at 16 MiB) and the connection events: connect, handshake, close and why, and responses dropped because the CLI had given up. Read it with `cat` to see exactly what your adapter sent. If the file does not exist or has no connection line, the adapter never reached the supervisor: look at the first row of the table.
