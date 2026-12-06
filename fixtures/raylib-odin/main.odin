// The scryport Odin + raylib fixture: a cube you can rotate (drag), zoom (wheel) and reset (R), with
// the scryport Debug Adapter embedded (adapters/odin/scryport).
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

// What `scryport inspect tree` shows as the props of the cube node.
Cube_Props :: struct {
	position: [3]f32,
	selected: bool,
}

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

CUBE_ID :: "cube-0"
CUBE_HALF :: 1.0 // DrawCube is 2 x 2 x 2

// The window rectangle that encloses the projected cube, or false when it is behind the camera or
// entirely off the screen.
cube_bounds :: proc() -> (rect: sp.Rect, ok: bool) {
	forward := camera.target - camera.position
	lo := rl.Vector2{max(f32), max(f32)}
	hi := rl.Vector2{-max(f32), -max(f32)}
	for sx in ([2]f32{-CUBE_HALF, CUBE_HALF}) {
		for sy in ([2]f32{-CUBE_HALF, CUBE_HALF}) {
			for sz in ([2]f32{-CUBE_HALF, CUBE_HALF}) {
				corner := rl.Vector3{sx, sy, sz}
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
	bounds: Maybe(sp.Rect)
	rect, on_screen := cube_bounds()
	if on_screen {
		bounds = rect
	}
	chosen, has_selection := state.selected.?
	props := Cube_Props {
		position = {0, 0, 0},
		selected = has_selection && chosen == CUBE_ID,
	}
	sp.node(b, CUBE_ID, "graph_node", "cube", visible = on_screen, bounds = bounds, props = &props)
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

	emit(`{{"event":"ready","width":%d,"height":%d}}`, rl.GetScreenWidth(), rl.GetScreenHeight())

	for !rl.WindowShouldClose() {
		if rl.IsMouseButtonPressed(.LEFT) {
			p := rl.GetMousePosition()
			emit(`{{"event":"mouse_down","button":"left","x":%d,"y":%d}}`, i32(p.x), i32(p.y))
		}
		if rl.IsMouseButtonDown(.LEFT) {
			d := rl.GetMouseDelta()
			state.camera.yaw -= d.x * 0.01
			state.camera.pitch = clamp(state.camera.pitch + d.y * 0.01, -1.4, 1.4)
		}
		if rl.IsMouseButtonReleased(.LEFT) {
			emit(`{{"event":"drag_end","yaw":%.3f,"pitch":%.3f}}`, state.camera.yaw, state.camera.pitch)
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

		cam := state.camera
		camera.position = {
			cam.distance * math.cos(cam.pitch) * math.sin(cam.yaw),
			cam.distance * math.sin(cam.pitch),
			cam.distance * math.cos(cam.pitch) * math.cos(cam.yaw),
		}

		rl.BeginDrawing()
		rl.ClearBackground(rl.RAYWHITE)
		rl.BeginMode3D(camera)
		rl.DrawCube({0, 0, 0}, 2, 2, 2, rl.RED)
		rl.DrawCubeWires({0, 0, 0}, 2, 2, 2, rl.MAROON)
		rl.DrawGrid(10, 1)
		rl.EndMode3D()
		rl.DrawText("drag: rotate  wheel: zoom  R: reset", 10, 10, 20, rl.DARKGRAY)
		rl.EndDrawing()
		sp.poll() // once per frame, after the frame was presented
	}
}
