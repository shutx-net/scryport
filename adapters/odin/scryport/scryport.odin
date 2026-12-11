/*
The scryport Debug Adapter for Odin applications (Debug Protocol 1, see doc/debug-protocol.md).

Embedding in three lines: `sp.init({app_name = ..., app_version = ..., state = &state, scene = build_scene})`
after the window exists, `defer sp.shutdown()`, and `sp.poll()` once per frame right after the frame
was presented (after `EndDrawing` in raylib). Build with `-collection:scryport=adapters/odin` and
`import sp "scryport:scryport"`; the embedding guide (doc/odin-adapter.md) describes the details.

The adapter does nothing unless the environment variable `SCRYPORT_DEBUG_SOCKET` is set and not empty,
that is, unless the application was started by `scryport launch`. It depends on `base:runtime` and
`core:` packages only. `-define:SCRYPORT_ADAPTER=false` turns every procedure into an empty one and
compiles no socket code at all (the default is `true`).

Besides the six methods of Phase 2, three optional methods are offered when the application sets the
matching `Config` field (doc/phase5.md section 6):
  - `capture` offers `Renderer.captureFrame`: the application hands over its own frame with `frame_rgba`;
  - `dispatch` offers `Input.dispatchEvent`: the application receives input events as `Event` values;
  - `log = true` offers `Log.subscribe`: the application forwards its log with `log`.
A `Config` that sets none of them offers exactly the six Phase 2 methods.
*/
package scryport

// Compile-time switch. The default must not depend on ODIN_DEBUG: a build without `-debug` (the flake's)
// would silently lose the adapter.
SCRYPORT_ADAPTER :: #config(SCRYPORT_ADAPTER, true)

// A rectangle in window pixels, origin at the top-left corner of the window.
Rect :: struct {
	x, y, width, height: i32,
}

// Called once per `Scene.getTree` / `Scene.getNode` request, inside `poll`. Describes the scene with
// `node`, `begin_children`, `end_children` and `skip_children`.
Scene_Proc :: #type proc(b: ^Scene_Builder)

// Called once per `Renderer.getMetrics` request, inside `poll`. Reports application-defined metrics
// with `metric`.
Metrics_Proc :: #type proc(b: ^Metrics_Builder)

// Called once per `Renderer.captureFrame` request, inside `poll`. Hands the application's frame over
// with exactly one call of `frame_rgba` and returns true. Returning false (or not calling `frame_rgba`
// successfully) fails the request.
Capture_Proc :: #type proc(f: ^Frame_Builder) -> bool

// Called once per event of an `Input.dispatchEvent` request, inside `poll`, in order. Returns true when
// the application handled the event; false fails the request and the later events are not delivered.
Dispatch_Proc :: #type proc(e: Event) -> bool

Event_Type :: enum {
	Pointer_Move,
	Pointer_Down,
	Pointer_Up,
	Wheel,
	Key_Down,
	Key_Up,
	Text,
}

Mouse_Button :: enum {
	None,
	Left,
	Middle,
	Right,
}

// One input event. Which fields are set depends on `type`; the others are zero.
Event :: struct {
	type:   Event_Type,
	x, y:   i32, // pointer and wheel events: window pixels, origin at the top-left corner
	button: Mouse_Button, // Pointer_Down, Pointer_Up
	dx, dy: i32, // Wheel: steps, dy > 0 is down, dx > 0 is right
	key:    string, // Key_Down, Key_Up: an X keysym name; valid during the call
	text:   string, // Text: UTF-8; valid during the call
}

Log_Level :: enum {
	Debug,
	Info,
	Warn,
	Error,
}

Config :: struct {
	app_name:    string,
	app_version: string,
	// A pointer to the application state (`state = &app.state`); the pointee is marshalled with
	// `core:encoding/json` for each `Runtime.getState`. It must stay valid until `shutdown`. nil (or
	// anything that is not a pointer): the method is not offered.
	state:       any,
	// nil: `Scene.getTree` and `Scene.getNode` are not offered.
	scene:       Scene_Proc,
	metrics:     Metrics_Proc,
	// nil: `Renderer.captureFrame` is not offered.
	capture:     Capture_Proc,
	// nil: `Input.dispatchEvent` is not offered.
	dispatch:    Dispatch_Proc,
	// true: `Log.subscribe` is offered and `log` forwards the application's log.
	log:         bool,
}

// Connects to the supervisor (once; there is no retry) when `SCRYPORT_DEBUG_SOCKET` is set. The strings
// in `cfg` are copied. Call it after the application has been set up, from the thread that calls `poll`.
init :: proc(cfg: Config) {
	when SCRYPORT_ADAPTER {
		adapter_init(&global, cfg)
	}
}

// Closes the connection. `poll` does nothing afterwards.
shutdown :: proc() {
	when SCRYPORT_ADAPTER {
		adapter_close(&global)
	}
}

// Call exactly once per frame, right after the frame was presented. Reads requests, answers them and
// writes what the socket accepts. Never blocks.
poll :: proc() {
	when SCRYPORT_ADAPTER {
		adapter_poll(&global)
	}
}

// Emits one scene node, in pre-order. `parent` is the node whose `begin_children` scope is open.
//
// `children` is the number of direct children when the application knows it cheaply (-1: unknown); it
// lets the adapter skip the children when only their count is needed. `props` is a pointer to (or a
// value of) any marshallable data; it is encoded during the call, so it only has to stay valid until
// `node` returns. Returns false when the request has been answered completely (the application may
// stop walking its scene).
node :: proc(
	b: ^Scene_Builder,
	id: string,
	type: string,
	label: Maybe(string) = nil,
	visible := true,
	bounds: Maybe(Rect) = nil,
	props: any = nil,
	children := -1,
) -> bool {
	when SCRYPORT_ADAPTER {
		return builder_node(b, id, type, label, visible, bounds, props, children)
	} else {
		return false
	}
}

// Adds one application-defined metric to the `extra` object of `Renderer.getMetrics`. `value` is any
// marshallable value; it is encoded during the call.
metric :: proc(b: ^Metrics_Builder, name: string, value: any) {
	when SCRYPORT_ADAPTER {
		builder_metric(b, name, value)
	}
}

// The nodes emitted until the matching `end_children` are the children of the node emitted last.
begin_children :: proc(b: ^Scene_Builder) {
	when SCRYPORT_ADAPTER {
		builder_begin_children(b)
	}
}

end_children :: proc(b: ^Scene_Builder) {
	when SCRYPORT_ADAPTER {
		builder_end_children(b)
	}
}

// True when the request needs nothing from the descendants of the node emitted last, so the
// application may skip walking them (it is always correct to emit them anyway).
skip_children :: proc(b: ^Scene_Builder) -> bool {
	when SCRYPORT_ADAPTER {
		return builder_skip_children(b)
	} else {
		return true
	}
}

// Hands the frame of a `Renderer.captureFrame` request over; call it once, inside the `Capture_Proc`.
// `pixels` holds RGBA8 rows (R, G, B, A order), `stride` bytes from the start of one row to the start of
// the next (0: `width * 4`), top row first. The adapter writes the file during the call, so `pixels` only
// has to stay valid until it returns. Returns false (and fails the request) when called outside a capture
// callback or twice, when `width` or `height` is below 1, `width * height` is over 2^26 (67,108,864),
// `stride` is below `width * 4`, `pixels` is too short for `height` rows, or the file could not be written.
frame_rgba :: proc(f: ^Frame_Builder, width, height: i32, pixels: []u8, stride := 0) -> bool {
	when SCRYPORT_ADAPTER {
		return builder_frame_rgba(f, width, height, pixels, stride)
	} else {
		return false
	}
}

// Forwards one log entry to the supervisor (`Log.entryAdded`). It does nothing unless the adapter is
// connected and `Config.log` is true, so a program that was not started by `scryport launch` collects
// nothing. At most 1,000 entries wait for the supervisor; later ones are dropped and counted. A message
// over 65,536 bytes is cut at a UTF-8 boundary and ends with U+2026; invalid UTF-8 is replaced with
// U+FFFD. Call it from the thread that calls `poll`, also from inside a callback.
log :: proc(level: Log_Level, message: string) {
	when SCRYPORT_ADAPTER {
		adapter_log(&global, level, message)
	}
}
