package main

import "core:fmt"
import "core:math"
import "core:os"
import rl "vendor:raylib"

DEFAULT_DISTANCE :: 10.0

main :: proc() {
	rl.SetConfigFlags({.WINDOW_RESIZABLE})
	rl.InitWindow(800, 600, "scryport-raylib-odin")
	defer rl.CloseWindow()
	rl.SetTargetFPS(60)

	yaw: f32 = 0.7
	pitch: f32 = 0.5
	distance: f32 = DEFAULT_DISTANCE

	camera := rl.Camera3D {
		target     = {0, 0, 0},
		up         = {0, 1, 0},
		fovy       = 45,
		projection = .PERSPECTIVE,
	}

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
			yaw -= d.x * 0.01
			pitch = clamp(pitch + d.y * 0.01, -1.4, 1.4)
		}
		if rl.IsMouseButtonReleased(.LEFT) {
			emit(`{{"event":"drag_end","yaw":%.3f,"pitch":%.3f}}`, yaw, pitch)
		}

		wheel := rl.GetMouseWheelMove()
		if wheel != 0 {
			distance = clamp(distance - wheel, 3, 30)
			emit(`{{"event":"zoom","wheel":%.3f,"distance":%.3f}}`, wheel, distance)
		}

		for {
			key := rl.GetKeyPressed()
			if key == .KEY_NULL {break}
			emit(`{{"event":"key","key":%d}}`, i32(key))
		}
		if rl.IsKeyPressed(.R) {
			yaw = 0.7
			pitch = 0.5
			distance = DEFAULT_DISTANCE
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

		camera.position = {
			distance * math.cos(pitch) * math.sin(yaw),
			distance * math.sin(pitch),
			distance * math.cos(pitch) * math.cos(yaw),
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
	}
}
