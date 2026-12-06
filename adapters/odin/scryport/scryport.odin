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
