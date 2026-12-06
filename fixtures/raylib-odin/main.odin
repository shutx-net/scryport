// The scryport Odin + raylib fixture: five labelled cubes you can rotate (drag), zoom (wheel), reset
// (R) and select (click), with the scryport Debug Adapter embedded (adapters/odin/scryport).
//
// `--animate` keeps the camera turning, so that the screen never settles (use `wait frames` there).
//
// Build from the repository root (the output path is gitignored):
//
//	odin build fixtures/raylib-odin -collection:scryport=adapters/odin -out:fixtures/raylib-odin/scryport-raylib-odin
//
// Add `-define:SCRYPORT_ADAPTER=false` to compile the adapter out. `nix build .#raylib-odin` and
// `nix build .#raylib-odin-noadapter` build both variants.
package main

import "core:fmt"
import "core:math"
import "core:os"
import rl "vendor:raylib"
import sp "scryport:scryport"

DEFAULT_YAW :: 0.7
DEFAULT_PITCH :: 0.5
DEFAULT_DISTANCE :: 10.0

// What `scryport inspect state` shows.
State :: struct {
	camera:   struct {
		yaw, pitch, distance: f32,
	},
	selected: Maybe(string),
}

// What `scryport inspect tree` shows as the props of a cube node.
Cube_Props :: struct {
	position: [3]f32,
	selected: bool,
}

Cube :: struct {
	id:       string,
	label:    cstring,
	position: [3]f32,
}

// Spread so that no cube hides the centre of another one while the camera turns all the way round
// (checked at the default pitch and distance); each is 2 * CUBE_HALF wide.
CUBES := [?]Cube {
	{"cube-0", "alpha", {1.25, -0.6, 2.8}},
	{"cube-1", "beta", {3.0, -0.2, -0.35}},
	{"cube-2", "gamma", {0.6, -0.75, -3.0}},
	{"cube-3", "delta", {-2.65, 0.2, -1.5}},
	{"cube-4", "epsilon", {-2.25, -0.5, 2.05}},
}
CUBE_HALF :: 0.6

CUBE_COLOR :: rl.SKYBLUE
CUBE_WIRE_COLOR :: rl.DARKBLUE
// Used for the selected cube and nowhere else.
SELECTED_COLOR :: rl.Color{255, 0, 220, 255}

CLICK_SLOP :: 4.0 // pixels the cursor may move between press and release and still be a click
ANIMATE_YAW_PER_FRAME :: 0.2 / 60 // slow: about 0.2 rad/s at 60 fps

// Package level, because the scene procedure of the adapter takes no user data.
state := State {
	camera = {yaw = DEFAULT_YAW, pitch = DEFAULT_PITCH, distance = DEFAULT_DISTANCE},
}
camera := rl.Camera3D {
	target     = {0, 0, 0},
	up         = {0, 1, 0},
	fovy       = 45,
	projection = .PERSPECTIVE,
}

update_camera :: proc() {
	cam := state.camera
	camera.position = {
		cam.distance * math.cos(cam.pitch) * math.sin(cam.yaw),
		cam.distance * math.sin(cam.pitch),
		cam.distance * math.cos(cam.pitch) * math.cos(cam.yaw),
	}
}

cube_box :: proc(c: Cube) -> rl.BoundingBox {
	return {min = c.position - CUBE_HALF, max = c.position + CUBE_HALF}
}

is_selected :: proc(c: Cube) -> bool {
	chosen, has_selection := state.selected.?
	return has_selection && chosen == c.id
}

// The window rectangle that encloses the projected cube, or false when it is behind the camera or
// entirely off the screen.
cube_bounds :: proc(c: Cube) -> (rect: sp.Rect, ok: bool) {
	forward := camera.target - camera.position
	lo := rl.Vector2{max(f32), max(f32)}
	hi := rl.Vector2{-max(f32), -max(f32)}
	for sx in ([2]f32{-CUBE_HALF, CUBE_HALF}) {
		for sy in ([2]f32{-CUBE_HALF, CUBE_HALF}) {
			for sz in ([2]f32{-CUBE_HALF, CUBE_HALF}) {
				corner := c.position + rl.Vector3{sx, sy, sz}
				if rl.Vector3DotProduct(corner - camera.position, forward) <= 0 {
					return {}, false
				}
				p := rl.GetWorldToScreen(corner, camera)
				lo = {min(lo.x, p.x), min(lo.y, p.y)}
				hi = {max(hi.x, p.x), max(hi.y, p.y)}
			}
		}
	}
	if hi.x < 0 || hi.y < 0 || lo.x > f32(rl.GetScreenWidth()) || lo.y > f32(rl.GetScreenHeight()) {
		return {}, false
	}
	x0, y0 := i32(math.floor(lo.x)), i32(math.floor(lo.y))
	x1, y1 := i32(math.ceil(hi.x)), i32(math.ceil(hi.y))
	return sp.Rect{x = x0, y = y0, width = x1 - x0, height = y1 - y0}, true
}

// Called by the adapter (inside sp.poll) for every scene request.
build_scene :: proc(b: ^sp.Scene_Builder) {
	for c in CUBES {
		bounds: Maybe(sp.Rect)
		rect, on_screen := cube_bounds(c)
		if on_screen {
			bounds = rect
		}
		props := Cube_Props {
			position = c.position,
			selected = is_selected(c),
		}
		if !sp.node(b, c.id, "graph_node", string(c.label), visible = on_screen, bounds = bounds, props = &props) {
			return
		}
	}
}

// The id of the cube under `cursor` (the nearest one along the ray), or nil on empty space.
pick :: proc(cursor: rl.Vector2) -> Maybe(string) {
	ray := rl.GetScreenToWorldRay(cursor, camera)
	nearest := max(f32)
	hit: Maybe(string)
	for c in CUBES {
		info := rl.GetRayCollisionBox(ray, cube_box(c))
		if info.hit && info.distance < nearest {
			nearest = info.distance
			hit = c.id
		}
	}
	return hit
}

main :: proc() {
	rl.SetConfigFlags({.WINDOW_RESIZABLE})
	rl.InitWindow(800, 600, "scryport-raylib-odin")
	defer rl.CloseWindow()
	rl.SetTargetFPS(60)

	sp.init({app_name = "scryport-raylib-odin", app_version = "0.1.0", state = &state, scene = build_scene})
	defer sp.shutdown()

	emit :: proc(format: string, args: ..any) {
		fmt.printfln(format, ..args)
		// stdout is a pipe under scryport: make sure each line leaves immediately.
		os.flush(os.stdout)
	}

	animate := false
	for arg in os.args[1:] {
		if arg == "--animate" {
			animate = true
		}
	}

	emit(`{{"event":"ready","width":%d,"height":%d}}`, rl.GetScreenWidth(), rl.GetScreenHeight())

	update_camera()
	press: rl.Vector2
	for !rl.WindowShouldClose() {
		if rl.IsMouseButtonPressed(.LEFT) {
			press = rl.GetMousePosition()
			emit(`{{"event":"mouse_down","button":"left","x":%d,"y":%d}}`, i32(press.x), i32(press.y))
		} else if rl.IsMouseButtonDown(.LEFT) {
			// Not on the press frame: the delta there is the jump of the cursor to the press position.
			d := rl.GetMouseDelta()
			state.camera.yaw -= d.x * 0.01
			state.camera.pitch = clamp(state.camera.pitch + d.y * 0.01, -1.4, 1.4)
		}
		if rl.IsMouseButtonReleased(.LEFT) {
			emit(`{{"event":"drag_end","yaw":%.3f,"pitch":%.3f}}`, state.camera.yaw, state.camera.pitch)
			// A click is a release that hardly moved from the press. `camera` is still the one that
			// was drawn last, which is what the user clicked on.
			release := rl.GetMousePosition()
			if rl.Vector2Distance(press, release) < CLICK_SLOP {
				picked := pick(release)
				if picked != state.selected {
					state.selected = picked
					if id, ok := picked.?; ok {
						emit(`{{"event":"select","id":"%s"}}`, id)
					} else {
						emit(`{{"event":"select","id":null}}`)
					}
				}
			}
		}

		wheel := rl.GetMouseWheelMove()
		if wheel != 0 {
			state.camera.distance = clamp(state.camera.distance - wheel, 3, 30)
			emit(`{{"event":"zoom","wheel":%.3f,"distance":%.3f}}`, wheel, state.camera.distance)
		}

		for {
			key := rl.GetKeyPressed()
			if key == .KEY_NULL {break}
			emit(`{{"event":"key","key":%d}}`, i32(key))
		}
		if rl.IsKeyPressed(.R) {
			state.camera = {
				yaw      = DEFAULT_YAW,
				pitch    = DEFAULT_PITCH,
				distance = DEFAULT_DISTANCE,
			}
			emit(`{{"event":"reset"}}`)
		}

		for {
			cp := rl.GetCharPressed()
			if cp == 0 {break}
			emit(`{{"event":"char","codepoint":%d}}`, i32(cp))
		}

		if rl.IsWindowResized() {
			emit(`{{"event":"resize","width":%d,"height":%d}}`, rl.GetScreenWidth(), rl.GetScreenHeight())
		}

		if animate {
			state.camera.yaw += ANIMATE_YAW_PER_FRAME
		}
		update_camera()

		rl.BeginDrawing()
		rl.ClearBackground(rl.RAYWHITE)
		rl.BeginMode3D(camera)
		for c in CUBES {
			size: f32 = 2 * CUBE_HALF
			rl.DrawCube(c.position, size, size, size, SELECTED_COLOR if is_selected(c) else CUBE_COLOR)
			rl.DrawCubeWires(c.position, size, size, size, CUBE_WIRE_COLOR)
		}
		rl.DrawGrid(10, 1)
		rl.EndMode3D()
		for c in CUBES {
			// The label sits above the cube.
			p := rl.GetWorldToScreen(c.position + {0, CUBE_HALF, 0}, camera)
			rl.DrawText(c.label, i32(p.x) - rl.MeasureText(c.label, 18) / 2, i32(p.y) - 24, 18, rl.DARKGRAY)
		}
		rl.DrawText("drag: rotate  wheel: zoom  R: reset", 10, 10, 20, rl.DARKGRAY)
		rl.EndDrawing()
		sp.poll() // once per frame, after the frame was presented
	}
}
