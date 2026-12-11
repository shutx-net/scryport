package scryport

import "base:runtime"
import "core:c"
import "core:encoding/json"
import "core:mem/virtual"
import "core:strings"
import "core:sys/posix"
import "core:testing"

// Run with:
//   odin test adapters/odin/scryport -collection:scryport=adapters/odin -out:<path outside the tree>
// Most tests drive an `Adapter` without a socket: bytes are fed into its read buffer, `poll_core`
// runs one frame, and the queued response bytes are collected from its write buffer.

when SCRYPORT_ADAPTER {

	Sample_Props :: struct {
		index:    int,
		selected: bool,
		note:     Maybe(string),
	}

	Test_State :: struct {
		camera:   struct {
			yaw, pitch, distance: f32,
		},
		selected: Maybe(string),
	}

	// How many times the sample scene called `node` in the current test (tests run in threads).
	@(thread_local)
	node_calls: int

	// An application that stops once the request is answered (`node` returned false).
	emit :: proc(b: ^Scene_Builder, index: int, id, kind, label: string) -> bool {
		if b.done {
			return false
		}
		node_calls += 1
		props := Sample_Props {
			index = index,
		}
		return node(b, id, kind, label, bounds = Rect{1, 2, 3, 4}, props = &props)
	}

	// window > (a > (a1, a2), b > b1), written the way an application would with skip_children.
	sample_scene :: proc(b: ^Scene_Builder) {
		node_calls = 0
		emit(b, 0, "window", "window", "Win")
		if skip_children(b) {
			return
		}
		begin_children(b)
		emit(b, 1, "a", "item", "alpha")
		if !skip_children(b) {
			begin_children(b)
			emit(b, 2, "a1", "leaf", "alpha one")
			emit(b, 3, "a2", "leaf", "beta")
			end_children(b)
		}
		emit(b, 4, "b", "item", "bravo")
		if !skip_children(b) {
			begin_children(b)
			emit(b, 5, "b1", "leaf", "alpha b1")
			end_children(b)
		}
		end_children(b)
	}

	// An endless row of top-level nodes; stops when `node` says the request is answered.
	row_scene :: proc(b: ^Scene_Builder) {
		node_calls = 0
		for _ in 0 ..< 100000 {
			node_calls += 1
			label := "x"
			if !node(b, "n", "item", label, children = 0) {
				break
			}
		}
	}

	tricky_scene :: proc(b: ^Scene_Builder) {
		note: Maybe(string) = "he said \"hi\"\n\ttab \x01 \xff end"
		props := Sample_Props {
			index = 7,
			note  = note,
		}
		node(b, "t\"1", "x\\y", "label éあ \xfe", visible = false, props = &props)
	}

	test_state := Test_State {
		camera = {yaw = 0.5, pitch = 0.25, distance = 10},
	}

	test_metrics :: proc(b: ^Metrics_Builder) {
		metric(b, "draw_calls", 42)
		metric(b, "name", "x")
	}

	Rig :: struct {
		a:    Adapter,
		next: int,
	}

	// A test's own memory: everything a test allocates through context.allocator goes to this arena.
	test_arena :: proc(t: ^testing.T, arena: ^virtual.Arena) -> runtime.Allocator {
		testing.expect(t, virtual.arena_init_growing(arena) == nil)
		return virtual.arena_allocator(arena)
	}

	rig_start :: proc(t: ^testing.T, r: ^Rig, cfg: Config, state: ^Test_State = nil) {
		cfg := cfg
		if state != nil {
			cfg.state = state
		}
		testing.expect(t, adapter_setup(&r.a, cfg, -1))
	}

	rig_stop :: proc(r: ^Rig) {
		adapter_close(&r.a)
	}

	is_null :: proc(v: json.Value) -> bool {
		_, ok := v.(json.Null)
		return ok
	}

	as_f64 :: proc(v: json.Value) -> f64 {
		#partial switch n in v {
		case json.Integer:
			return f64(n)
		case json.Float:
			return n
		}
		return -1e99
	}

	// The state is attached by `rig_start` (an `any` made in a callee would dangle).
	full_config :: proc() -> Config {
		return Config{app_name = "demo", app_version = "1.2.3", scene = sample_scene, metrics = test_metrics}
	}

	feed :: proc(a: ^Adapter, text: string) {
		append(&a.rbuf, text)
	}

	step :: proc(a: ^Adapter) {
		poll_core(a, 16, true)
	}

	// The lines the adapter has queued, parsed; the queue is emptied.
	take :: proc(a: ^Adapter) -> [dynamic]json.Object {
		out: [dynamic]json.Object
		text := strings.clone(string(a.wbuf[a.wpos:]))
		clear(&a.wbuf)
		a.wpos = 0
		for line in strings.split_lines(text) {
			if len(line) == 0 {
				continue
			}
			value, err := json.parse(transmute([]byte)line, .JSON, true)
			if err != .None {
				panic(line)
			}
			append(&out, value.(json.Object))
		}
		return out
	}

	// Sends one request, runs one poll and returns the single response.
	call :: proc(t: ^testing.T, r: ^Rig, method: string, params := "{}") -> json.Object {
		r.next += 1
		line := strings.concatenate(
			{`{"jsonrpc":"2.0","id":`, itoa(r.next), `,"method":"`, method, `","params":`, params, "}\n"},
		)
		feed(&r.a, line)
		step(&r.a)
		msgs := take(&r.a)
		testing.expect_value(t, len(msgs), 1)
		if len(msgs) != 1 {
			return {}
		}
		testing.expect_value(t, msgs[0]["id"].(json.Integer), json.Integer(r.next))
		return msgs[0]
	}

	itoa :: proc(n: int) -> string {
		sb := strings.builder_make()
		strings.write_int(&sb, n)
		return strings.to_string(sb)
	}

	result_of :: proc(m: json.Object) -> json.Object {
		return m["result"].(json.Object)
	}

	error_code :: proc(m: json.Object) -> int {
		e, ok := m["error"].(json.Object)
		if !ok {
			return 0
		}
		return int(e["code"].(json.Integer))
	}

	node_ids :: proc(m: json.Object) -> [dynamic]string {
		ids: [dynamic]string
		for v in result_of(m)["nodes"].(json.Array) {
			append(&ids, v.(json.Object)["id"].(json.String))
		}
		return ids
	}

	expect_ids :: proc(t: ^testing.T, m: json.Object, want: []string, loc := #caller_location) {
		got := node_ids(m)
		ok := len(got) == len(want)
		for i in 0 ..< min(len(got), len(want)) {
			ok &&= got[i] == want[i]
		}
		testing.expectf(t, ok, "nodes %v, want %v", got[:], want, loc = loc)
	}

	node_at :: proc(m: json.Object, i: int) -> json.Object {
		return result_of(m)["nodes"].(json.Array)[i].(json.Object)
	}

	@(test)
	handshake_lists_the_implemented_methods :: proc(t: ^testing.T) {
		arena: virtual.Arena
		context.allocator = test_arena(t, &arena)
		defer virtual.arena_destroy(&arena)
		r: Rig
		rig_start(t, &r, full_config(), &test_state)
		defer rig_stop(&r)
		m := call(t, &r, "Application.getInfo", `{"protocol":1,"session":"t"}`)
		res := result_of(m)
		testing.expect_value(t, res["protocol"].(json.Integer), 1)
		testing.expect_value(t, res["adapter"].(json.Object)["name"].(json.String), "scryport-odin")
		testing.expect_value(t, res["app"].(json.Object)["name"].(json.String), "demo")
		testing.expect_value(t, res["app"].(json.Object)["version"].(json.String), "1.2.3")
		testing.expect_value(t, len(res["methods"].(json.Array)), 6)
		testing.expect(t, "frame" not_in res)

		// Without state and scene only the methods the adapter implements itself are offered.
		bare: Rig
		rig_start(t, &bare, Config{app_name = "bare"})
		defer rig_stop(&bare)
		m = call(t, &bare, "Application.getInfo")
		methods := result_of(m)["methods"].(json.Array)
		testing.expect_value(t, len(methods), 3)
		testing.expect_value(t, methods[0].(json.String), "Application.getInfo")
		testing.expect_value(t, methods[1].(json.String), "Renderer.getMetrics")
		testing.expect_value(t, methods[2].(json.String), "Renderer.waitFrames")
		for name in ([]string{"Runtime.getState", "Scene.getTree", "Scene.getNode", "Scene.nope"}) {
			testing.expect_value(t, error_code(call(t, &bare, name)), ERR_METHOD_NOT_FOUND)
		}
		testing.expect_value(t, error_code(call(t, &bare, "Renderer.getMetrics")), 0)
	}

	@(test)
	tree_without_filters_is_preorder_with_parents :: proc(t: ^testing.T) {
		arena: virtual.Arena
		context.allocator = test_arena(t, &arena)
		defer virtual.arena_destroy(&arena)
		r: Rig
		rig_start(t, &r, full_config(), &test_state)
		defer rig_stop(&r)
		m := call(t, &r, "Scene.getTree")
		expect_ids(t, m, {"window", "a", "a1", "a2", "b", "b1"})
		testing.expect_value(t, result_of(m)["truncated"].(json.Boolean), false)
		testing.expect_value(t, result_of(m)["frame"].(json.Integer), 1)
		first := node_at(m, 0)
		testing.expect(t, is_null(first["parent"]))
		testing.expect_value(t, node_at(m, 2)["parent"].(json.String), "a")
		testing.expect_value(t, first["label"].(json.String), "Win")
		testing.expect_value(t, first["visible"].(json.Boolean), true)
		testing.expect_value(t, first["bounds"].(json.Object)["width"].(json.Integer), 3)
		testing.expect_value(t, node_at(m, 3)["props"].(json.Object)["index"].(json.Integer), 3)
		for i in 0 ..< 6 {
			testing.expect(t, "child_count" not_in node_at(m, i))
		}
	}

	@(test)
	tree_depth_without_root_counts_top_level_as_one :: proc(t: ^testing.T) {
		arena: virtual.Arena
		context.allocator = test_arena(t, &arena)
		defer virtual.arena_destroy(&arena)
		r: Rig
		rig_start(t, &r, full_config(), &test_state)
		defer rig_stop(&r)
		m := call(t, &r, "Scene.getTree", `{"depth":1}`)
		expect_ids(t, m, {"window"})
		testing.expect_value(t, node_at(m, 0)["child_count"].(json.Integer), 2)

		m = call(t, &r, "Scene.getTree", `{"depth":2}`)
		expect_ids(t, m, {"window", "a", "b"})
		testing.expect(t, "child_count" not_in node_at(m, 0))
		testing.expect_value(t, node_at(m, 1)["child_count"].(json.Integer), 2)
		testing.expect_value(t, node_at(m, 2)["child_count"].(json.Integer), 1)

		m = call(t, &r, "Scene.getTree", `{"depth":3}`)
		expect_ids(t, m, {"window", "a", "a1", "a2", "b", "b1"})
		for i in 0 ..< 6 {
			testing.expect(t, "child_count" not_in node_at(m, i))
		}
	}

	@(test)
	tree_root_is_included_at_depth_zero :: proc(t: ^testing.T) {
		arena: virtual.Arena
		context.allocator = test_arena(t, &arena)
		defer virtual.arena_destroy(&arena)
		r: Rig
		rig_start(t, &r, full_config(), &test_state)
		defer rig_stop(&r)
		m := call(t, &r, "Scene.getTree", `{"root":"a"}`)
		expect_ids(t, m, {"a", "a1", "a2"})
		testing.expect_value(t, node_at(m, 0)["parent"].(json.String), "window") // the original parent

		m = call(t, &r, "Scene.getTree", `{"root":"window","depth":1}`)
		expect_ids(t, m, {"window", "a", "b"})
		testing.expect_value(t, node_at(m, 1)["child_count"].(json.Integer), 2)
		testing.expect(t, "child_count" not_in node_at(m, 0))

		// A leaf root with a depth: nothing was cut off, so there is no child_count.
		m = call(t, &r, "Scene.getTree", `{"root":"a1","depth":1}`)
		expect_ids(t, m, {"a1"})
		testing.expect(t, "child_count" not_in node_at(m, 0))

		m = call(t, &r, "Scene.getTree", `{"root":"b"}`)
		expect_ids(t, m, {"b", "b1"})
	}

	@(test)
	tree_filters_do_not_prune_and_keep_original_parents :: proc(t: ^testing.T) {
		arena: virtual.Arena
		context.allocator = test_arena(t, &arena)
		defer virtual.arena_destroy(&arena)
		r: Rig
		rig_start(t, &r, full_config(), &test_state)
		defer rig_stop(&r)
		m := call(t, &r, "Scene.getTree", `{"type":"leaf"}`)
		expect_ids(t, m, {"a1", "a2", "b1"})
		testing.expect_value(t, node_at(m, 2)["parent"].(json.String), "b") // b itself is not in the result

		expect_ids(t, call(t, &r, "Scene.getTree", `{"label":"alpha"}`), {"a", "a1", "b1"})
		expect_ids(t, call(t, &r, "Scene.getTree", `{"label":"Alpha"}`), {}) // case-sensitive
		expect_ids(t, call(t, &r, "Scene.getTree", `{"label":"alpha","type":"leaf"}`), {"a1", "b1"})
		expect_ids(t, call(t, &r, "Scene.getTree", `{"root":"a","type":"item"}`), {"a"})

		// The depth limit applies below a filtered-out node too, and a filtered-out node at the
		// limit gets no child_count because it is not returned.
		m = call(t, &r, "Scene.getTree", `{"depth":2,"type":"item"}`)
		expect_ids(t, m, {"a", "b"})
		testing.expect_value(t, node_at(m, 0)["child_count"].(json.Integer), 2)
		expect_ids(t, call(t, &r, "Scene.getTree", `{"depth":1,"type":"item"}`), {})
	}

	@(test)
	tree_limit_truncates_after_filtering :: proc(t: ^testing.T) {
		arena: virtual.Arena
		context.allocator = test_arena(t, &arena)
		defer virtual.arena_destroy(&arena)
		r: Rig
		rig_start(t, &r, full_config(), &test_state)
		defer rig_stop(&r)
		cases := []struct {
			params:    string,
			ids:       []string,
			truncated: bool,
		} {
			{`{"limit":2}`, {"window", "a"}, true},
			{`{"limit":6}`, {"window", "a", "a1", "a2", "b", "b1"}, false}, // no further node existed
			{`{"limit":5}`, {"window", "a", "a1", "a2", "b"}, true},
			{`{"type":"leaf","limit":3}`, {"a1", "a2", "b1"}, false},
			{`{"type":"leaf","limit":2}`, {"a1", "a2"}, true},
			{`{"depth":2,"limit":1}`, {"window"}, true},
		}
		for c in cases {
			m := call(t, &r, "Scene.getTree", c.params)
			expect_ids(t, m, c.ids)
			testing.expect_value(t, result_of(m)["truncated"].(json.Boolean), c.truncated)
		}
	}

	@(test)
	tree_param_errors :: proc(t: ^testing.T) {
		arena: virtual.Arena
		context.allocator = test_arena(t, &arena)
		defer virtual.arena_destroy(&arena)
		r: Rig
		rig_start(t, &r, full_config(), &test_state)
		defer rig_stop(&r)
		testing.expect_value(t, error_code(call(t, &r, "Scene.getTree", `{"root":"nope"}`)), ERR_NODE_NOT_FOUND)
		for bad in ([]string {
					`{"depth":0}`,
					`{"limit":0}`,
					`{"limit":"x"}`,
					`{"depth":1.5}`,
					`{"depth":2.0}`,
					`{"root":3}`,
					`{"type":[]}`,
					`{"label":null}`,
					`[]`,
					`3`,
				}) {
			testing.expect_value(t, error_code(call(t, &r, "Scene.getTree", bad)), ERR_INVALID_PARAMS)
		}
		m := call(t, &r, "Scene.getTree", `null`)
		testing.expect_value(t, len(node_ids(m)), 6)
	}

	@(test)
	node_lookup :: proc(t: ^testing.T) {
		arena: virtual.Arena
		context.allocator = test_arena(t, &arena)
		defer virtual.arena_destroy(&arena)
		r: Rig
		rig_start(t, &r, full_config(), &test_state)
		defer rig_stop(&r)
		m := call(t, &r, "Scene.getNode", `{"id":"a1"}`)
		res := result_of(m)
		testing.expect_value(t, res["frame"].(json.Integer), 1)
		n := res["node"].(json.Object)
		testing.expect_value(t, n["id"].(json.String), "a1")
		testing.expect_value(t, n["parent"].(json.String), "a")
		testing.expect_value(t, n["type"].(json.String), "leaf")
		testing.expect(t, "child_count" not_in n)
		testing.expect_value(t, node_calls, 3) // window, a, a1: the walk stops at the node

		n = result_of(call(t, &r, "Scene.getNode", `{"id":"window"}`))["node"].(json.Object)
		testing.expect(t, is_null(n["parent"]))
		testing.expect_value(t, error_code(call(t, &r, "Scene.getNode", `{"id":"nope"}`)), ERR_NODE_NOT_FOUND)
		testing.expect_value(t, error_code(call(t, &r, "Scene.getNode", `{}`)), ERR_INVALID_PARAMS)
		testing.expect_value(t, error_code(call(t, &r, "Scene.getNode", `{"id":3}`)), ERR_INVALID_PARAMS)
	}

	@(test)
	scene_walk_is_cut_short :: proc(t: ^testing.T) {
		arena: virtual.Arena
		context.allocator = test_arena(t, &arena)
		defer virtual.arena_destroy(&arena)
		r: Rig
		rig_start(t, &r, full_config(), &test_state)
		defer rig_stop(&r)

		// depth 1: window is returned (its children are only counted), a and b are counted, and
		// the grandchildren are skipped.
		call(t, &r, "Scene.getTree", `{"depth":1}`)
		testing.expect_value(t, node_calls, 3)
		// A filtered-out node at the limit needs no children at all.
		call(t, &r, "Scene.getTree", `{"depth":1,"type":"item"}`)
		testing.expect_value(t, node_calls, 1)
		// root: the walk ends when the subtree of the root has been left.
		call(t, &r, "Scene.getTree", `{"root":"a"}`)
		testing.expect_value(t, node_calls, 5) // window, a, a1, a2 and then b ends it
		// limit: the walk stops at the first node that does not fit.
		call(t, &r, "Scene.getTree", `{"limit":2}`)
		testing.expect_value(t, node_calls, 3)

		rows: Rig
		rig_start(t, &rows, Config{app_name = "rows", scene = row_scene})
		defer rig_stop(&rows)
		m := call(t, &rows, "Scene.getTree", `{"limit":200}`)
		testing.expect_value(t, len(node_ids(m)), 200)
		testing.expect_value(t, result_of(m)["truncated"].(json.Boolean), true)
		testing.expect_value(t, node_calls, 201)
	}

	@(test)
	node_values_are_encoded_when_node_is_called :: proc(t: ^testing.T) {
		arena: virtual.Arena
		context.allocator = test_arena(t, &arena)
		defer virtual.arena_destroy(&arena)
		r: Rig
		rig_start(t, &r, Config{app_name = "t", scene = tricky_scene})
		defer rig_stop(&r)
		m := call(t, &r, "Scene.getTree")
		n := node_at(m, 0)
		testing.expect_value(t, n["id"].(json.String), "t\"1")
		testing.expect_value(t, n["type"].(json.String), "x\\y")
		testing.expect_value(t, n["label"].(json.String), "label éあ �")
		testing.expect_value(t, n["visible"].(json.Boolean), false)
		testing.expect(t, "bounds" not_in n)
		props := n["props"].(json.Object)
		testing.expect_value(t, props["index"].(json.Integer), 7)
		testing.expect_value(t, props["selected"].(json.Boolean), false)
		testing.expect(t, props["note"].(json.String) != "")
	}

	@(test)
	state_and_metrics :: proc(t: ^testing.T) {
		arena: virtual.Arena
		context.allocator = test_arena(t, &arena)
		defer virtual.arena_destroy(&arena)
		state := Test_State {
			camera = {yaw = 0.5, pitch = 0.25, distance = 10},
		}
		cfg := full_config()
		cfg.state = &state
		r: Rig
		rig_start(t, &r, cfg)
		defer rig_stop(&r)
		m := call(t, &r, "Runtime.getState")
		res := result_of(m)
		testing.expect_value(t, res["frame"].(json.Integer), 1)
		encoded := res["state"].(json.Object)
		camera := encoded["camera"].(json.Object)
		testing.expect_value(t, as_f64(camera["yaw"]), 0.5)
		testing.expect_value(t, as_f64(camera["distance"]), 10)
		testing.expect(t, is_null(encoded["selected"]))
		state.selected = "cube-0"
		m = call(t, &r, "Runtime.getState")
		testing.expect_value(t, result_of(m)["state"].(json.Object)["selected"].(json.String), "cube-0")

		// Every `call` is one poll with a 16 ms interval, so three polls give three 16 ms intervals.
		m = call(t, &r, "Renderer.getMetrics")
		res = result_of(m)
		ft := res["frame_time_ms"].(json.Object)
		testing.expect_value(t, as_f64(res["fps"]), 62.5)
		testing.expect_value(t, as_f64(ft["last"]), 16)
		testing.expect_value(t, as_f64(ft["avg"]), 16)
		testing.expect_value(t, as_f64(ft["max"]), 16)
		testing.expect_value(t, res["extra"].(json.Object)["draw_calls"].(json.Integer), 42)
		testing.expect_value(t, res["extra"].(json.Object)["name"].(json.String), "x")

		// Only the last 60 intervals count.
		fresh: Rig
		rig_start(t, &fresh, Config{app_name = "m"})
		defer rig_stop(&fresh)
		for _ in 0 ..< 10 {
			poll_core(&fresh.a, 100, true)
		}
		for _ in 0 ..< 60 {
			poll_core(&fresh.a, 10, true)
		}
		testing.expect_value(t, fresh.a.n_intervals, METRIC_WINDOW)
		m = call(t, &fresh, "Renderer.getMetrics") // adds a 16 ms interval, so 59 of 10 ms and one of 16
		res = result_of(m)
		ft = res["frame_time_ms"].(json.Object)
		testing.expect_value(t, as_f64(ft["max"]), 16) // the 100 ms intervals fell out
		testing.expect_value(t, as_f64(ft["last"]), 16)
		testing.expect_value(t, as_f64(ft["avg"]), 10.1) // (59 * 10 + 16) / 60 = 10.1
		testing.expect_value(t, len(res["extra"].(json.Object)), 0)
	}

	@(test)
	metrics_before_two_polls_are_zero :: proc(t: ^testing.T) {
		arena: virtual.Arena
		context.allocator = test_arena(t, &arena)
		defer virtual.arena_destroy(&arena)
		r: Rig
		rig_start(t, &r, Config{app_name = "m"})
		defer rig_stop(&r)
		feed(&r.a, `{"jsonrpc":"2.0","id":1,"method":"Renderer.getMetrics"}` + "\n")
		poll_core(&r.a, 0, false) // the first poll has no interval
		m := take(&r.a)[0]
		res := result_of(m)
		testing.expect_value(t, as_f64(res["fps"]), 0)
		ft := res["frame_time_ms"].(json.Object)
		testing.expect_value(t, as_f64(ft["last"]), 0)
		testing.expect_value(t, as_f64(ft["avg"]), 0)
		testing.expect_value(t, as_f64(ft["max"]), 0)
	}

	@(test)
	wait_frames_counts_polls_after_the_reading_poll :: proc(t: ^testing.T) {
		arena: virtual.Arena
		context.allocator = test_arena(t, &arena)
		defer virtual.arena_destroy(&arena)
		r: Rig
		rig_start(t, &r, full_config(), &test_state)
		defer rig_stop(&r)
		call(t, &r, "Application.getInfo") // frame 1
		feed(&r.a, `{"jsonrpc":"2.0","id":100,"method":"Renderer.waitFrames","params":{"count":3}}` + "\n")
		step(&r.a) // frame 2 reads the request, k = 2
		testing.expect_value(t, r.a.frame, 2)
		testing.expect_value(t, len(take(&r.a)), 0)
		step(&r.a) // 3
		testing.expect_value(t, len(take(&r.a)), 0)
		step(&r.a) // 4
		testing.expect_value(t, len(take(&r.a)), 0)
		step(&r.a) // 5 = k + count
		m := take(&r.a)
		testing.expect_value(t, len(m), 1)
		testing.expect_value(t, m[0]["id"].(json.Integer), 100)
		testing.expect_value(t, result_of(m[0])["frame"].(json.Integer), 5)
		step(&r.a)
		testing.expect_value(t, len(take(&r.a)), 0) // answered once
	}

	@(test)
	wait_frames_may_answer_after_later_requests :: proc(t: ^testing.T) {
		arena: virtual.Arena
		context.allocator = test_arena(t, &arena)
		defer virtual.arena_destroy(&arena)
		r: Rig
		rig_start(t, &r, full_config(), &test_state)
		defer rig_stop(&r)
		call(t, &r, "Application.getInfo")
		feed(&r.a, `{"jsonrpc":"2.0","id":10,"method":"Renderer.waitFrames","params":{"count":1}}` + "\n")
		feed(&r.a, `{"jsonrpc":"2.0","id":11,"method":"Runtime.getState"}` + "\n")
		step(&r.a)
		m := take(&r.a)
		testing.expect_value(t, len(m), 1)
		testing.expect_value(t, m[0]["id"].(json.Integer), 11)
		step(&r.a)
		m = take(&r.a)
		testing.expect_value(t, len(m), 1)
		testing.expect_value(t, m[0]["id"].(json.Integer), 10)
		testing.expect_value(t, result_of(m[0])["frame"].(json.Integer), 3)
	}

	@(test)
	wait_frames_bounds :: proc(t: ^testing.T) {
		arena: virtual.Arena
		context.allocator = test_arena(t, &arena)
		defer virtual.arena_destroy(&arena)
		r: Rig
		rig_start(t, &r, full_config(), &test_state)
		defer rig_stop(&r)
		for bad in ([]string{`{"count":0}`, `{"count":601}`, `{"count":-1}`, `{"count":1.5}`, `{"count":"2"}`, `{}`, `null`}) {
			testing.expect_value(t, error_code(call(t, &r, "Renderer.waitFrames", bad)), ERR_INVALID_PARAMS)
		}
		feed(&r.a, `{"jsonrpc":"2.0","id":50,"method":"Renderer.waitFrames","params":{"count":1}}` + "\n")
		feed(&r.a, `{"jsonrpc":"2.0","id":51,"method":"Renderer.waitFrames","params":{"count":600}}` + "\n")
		step(&r.a)
		testing.expect_value(t, len(take(&r.a)), 0)
		testing.expect_value(t, len(r.a.pending), 2)
		step(&r.a)
		testing.expect_value(t, len(take(&r.a)), 1)
		testing.expect_value(t, len(r.a.pending), 1)
	}

	@(test)
	malformed_lines_get_standard_errors :: proc(t: ^testing.T) {
		arena: virtual.Arena
		context.allocator = test_arena(t, &arena)
		defer virtual.arena_destroy(&arena)
		r: Rig
		rig_start(t, &r, full_config(), &test_state)
		defer rig_stop(&r)
		feed(&r.a, "garbage\n[]\n" + `{"jsonrpc":"2.0","id":9}` + "\n\n")
		feed(&r.a, `{"jsonrpc":"2.0","method":"Runtime.getState"}` + "\n")
		feed(&r.a, `{"jsonrpc":"2.0","id":[1],"method":"Runtime.getState"}` + "\n")
		feed(&r.a, `{"jsonrpc":"1.0","id":3,"method":"Runtime.getState"}` + "\n")
		step(&r.a)
		m := take(&r.a)
		testing.expect_value(t, len(m), 5) // the notification gets no response
		testing.expect_value(t, error_code(m[0]), ERR_PARSE)
		testing.expect(t, is_null(m[0]["id"]))
		testing.expect_value(t, error_code(m[1]), ERR_INVALID_REQUEST)
		testing.expect_value(t, error_code(m[2]), ERR_INVALID_REQUEST)
		testing.expect_value(t, m[2]["id"].(json.Integer), 9)
		testing.expect_value(t, error_code(m[3]), ERR_INVALID_REQUEST)
		testing.expect(t, is_null(m[3]["id"]))
		testing.expect_value(t, error_code(m[4]), ERR_INVALID_REQUEST)
		testing.expect_value(t, m[4]["id"].(json.Integer), 3)
		testing.expect(t, r.a.active)

		// ids are echoed as they came: integers stay integers, strings stay strings
		feed(&r.a, `{"jsonrpc":"2.0","id":"abc","method":"Runtime.getState","extra":1}` + "\n")
		feed(&r.a, `{"jsonrpc":"2.0","id":4503599627370497,"method":"Runtime.getState"}` + "\n")
		step(&r.a)
		m = take(&r.a)
		testing.expect_value(t, len(m), 2)
		testing.expect_value(t, m[0]["id"].(json.String), "abc")
		testing.expect_value(t, m[1]["id"].(json.Integer), 4503599627370497)
	}

	@(test)
	lines_are_reassembled_across_reads :: proc(t: ^testing.T) {
		arena: virtual.Arena
		context.allocator = test_arena(t, &arena)
		defer virtual.arena_destroy(&arena)
		r: Rig
		rig_start(t, &r, full_config(), &test_state)
		defer rig_stop(&r)
		feed(&r.a, `{"jsonrpc":"2.0","id":5,`)
		step(&r.a)
		testing.expect_value(t, len(take(&r.a)), 0)
		feed(&r.a, `"method":"Runtime.getState"}`)
		step(&r.a)
		testing.expect_value(t, len(take(&r.a)), 0) // no line feed yet
		feed(&r.a, "\n" + `{"jsonrpc":"2.0","id":6,"method":"Runtime.getState"}` + "\n" + `{"jsonrpc":"2.0","id":7,`)
		step(&r.a)
		m := take(&r.a)
		testing.expect_value(t, len(m), 2)
		testing.expect_value(t, m[0]["id"].(json.Integer), 5)
		testing.expect_value(t, m[1]["id"].(json.Integer), 6)
		feed(&r.a, `"method":"Runtime.getState"}` + "\n")
		step(&r.a)
		testing.expect_value(t, take(&r.a)[0]["id"].(json.Integer), 7)
	}

	@(test)
	a_line_over_the_cap_ends_the_connection :: proc(t: ^testing.T) {
		arena: virtual.Arena
		context.allocator = test_arena(t, &arena)
		defer virtual.arena_destroy(&arena)
		big := make([]byte, MAX_LINE + 1)
		for &ch in big {
			ch = 'x'
		}

		// an unterminated line
		r: Rig
		rig_start(t, &r, full_config(), &test_state)
		defer rig_stop(&r)
		append(&r.a.rbuf, ..big[:MAX_LINE])
		step(&r.a)
		testing.expect(t, r.a.active) // exactly at the cap: still a partial line
		append(&r.a.rbuf, 'x')
		step(&r.a)
		testing.expect(t, !r.a.active)
		testing.expect_value(t, len(r.a.rbuf), 0)
		frame := r.a.frame
		step(&r.a)
		testing.expect_value(t, r.a.frame, frame) // inert: poll does nothing

		// a terminated line
		l: Rig
		rig_start(t, &l, full_config())
		defer rig_stop(&l)
		append(&l.a.rbuf, ..big)
		append(&l.a.rbuf, '\n')
		step(&l.a)
		testing.expect(t, !l.a.active)

		// a line of exactly the cap length is parsed (and is not JSON here)
		e: Rig
		rig_start(t, &e, full_config())
		defer rig_stop(&e)
		append(&e.a.rbuf, ..big[:MAX_LINE])
		append(&e.a.rbuf, '\n')
		step(&e.a)
		testing.expect(t, e.a.active)
		testing.expect_value(t, error_code(take(&e.a)[0]), ERR_PARSE)
	}

	@(test)
	a_response_over_the_cap_becomes_an_error_and_keeps_the_connection :: proc(t: ^testing.T) {
		arena: virtual.Arena
		context.allocator = test_arena(t, &arena)
		defer virtual.arena_destroy(&arena)

		// End to end: a state that encodes to more than 16 MiB.
		huge := make([]byte, MAX_LINE)
		for &ch in huge {
			ch = 'x'
		}
		big_state := Test_State {
			selected = string(huge),
		}
		r: Rig
		rig_start(t, &r, full_config(), &big_state)
		defer rig_stop(&r)
		m := call(t, &r, "Runtime.getState")
		testing.expect_value(t, error_code(m), ERR_APP_FAILED)
		testing.expect_value(t, m["error"].(json.Object)["message"].(json.String), RESULT_TOO_LARGE)
		testing.expect(t, r.a.active)
		testing.expect_value(t, len(r.a.wbuf), 0) // nothing over the cap was queued
		// the connection still serves requests
		testing.expect(t, call(t, &r, "Application.getInfo")["result"] != nil)

		// At the boundary: the line, line feed included, may be exactly MAX_LINE bytes long.
		prefix := `{"jsonrpc":"2.0","id":7,"result":`
		fill := MAX_LINE - len(prefix) - len("}\n")
		body := string(huge[:fill])
		b: Rig
		rig_start(t, &b, full_config())
		defer rig_stop(&b)
		send_result(&b.a, "7", body)
		testing.expect_value(t, len(b.a.wbuf), MAX_LINE)
		clear(&b.a.wbuf)
		send_result(&b.a, "7", string(huge[:fill + 1]))
		msgs := take(&b.a)
		testing.expect_value(t, len(msgs), 1)
		testing.expect_value(t, msgs[0]["id"].(json.Integer), 7)
		testing.expect_value(t, error_code(msgs[0]), ERR_APP_FAILED)
		testing.expect(t, b.a.active)

		// An error that cannot fit either (a request id of nearly 16 MiB) is dropped, not sent.
		clear(&b.a.wbuf)
		send_error(&b.a, string(huge), {ERR_APP_FAILED, "x"})
		testing.expect_value(t, len(b.a.wbuf), 0)
		testing.expect(t, b.a.active)
	}

	@(test)
	connection_loss_makes_the_adapter_inert :: proc(t: ^testing.T) {
		arena: virtual.Arena
		context.allocator = test_arena(t, &arena)
		defer virtual.arena_destroy(&arena)
		r: Rig
		rig_start(t, &r, full_config(), &test_state)
		defer rig_stop(&r)
		feed(&r.a, `{"jsonrpc":"2.0","id":1,"method":"Renderer.waitFrames","params":{"count":5}}` + "\n")
		step(&r.a)
		testing.expect_value(t, len(r.a.pending), 1)
		connection_lost(&r.a)
		testing.expect(t, !r.a.active)
		step(&r.a)
		step(&r.a)
		testing.expect_value(t, r.a.frame, 1)
		connection_lost(&r.a) // idempotent
		adapter_close(&r.a)
	}

	@(test)
	the_adapter_stays_off_without_the_environment_variable :: proc(t: ^testing.T) {
		arena: virtual.Arena
		context.allocator = test_arena(t, &arena)
		defer virtual.arena_destroy(&arena)
		posix.unsetenv(ENV_SOCKET)
		_, ok := connect_from_env()
		testing.expect(t, !ok)
		posix.setenv(ENV_SOCKET, "", true)
		_, ok = connect_from_env()
		testing.expect(t, !ok)
		posix.setenv(ENV_SOCKET, "/nonexistent/dir/debug.sock", true)
		_, ok = connect_from_env()
		testing.expect(t, !ok)
		long := strings.repeat("x", 200, context.allocator)
		defer delete(long)
		posix.setenv(ENV_SOCKET, strings.clone_to_cstring(long, context.allocator), true)
		_, ok = connect_from_env()
		testing.expect(t, !ok)
		posix.unsetenv(ENV_SOCKET)
	}

	// A real (socketpair) connection: responses larger than the socket buffer are kept and sent by
	// later polls, and the socket is non-blocking.
	@(test)
	unsent_bytes_are_kept_for_the_next_poll :: proc(t: ^testing.T) {
		arena: virtual.Arena
		context.allocator = test_arena(t, &arena)
		defer virtual.arena_destroy(&arena)
		sv: [2]posix.FD
		testing.expect(t, posix.socketpair(.UNIX, .STREAM, .IP, &sv) == .OK)
		flags := posix.fcntl(sv[0], .GETFL)
		testing.expect(t, posix.fcntl(sv[0], .SETFL, flags | c.int(posix.O_NONBLOCK)) != -1)
		peer_flags := posix.fcntl(sv[1], .GETFL)
		testing.expect(t, posix.fcntl(sv[1], .SETFL, peer_flags | c.int(posix.O_NONBLOCK)) != -1)

		a: Adapter
		testing.expect(t, adapter_setup(&a, Config{app_name = "big", scene = row_scene}, sv[0]))
		defer adapter_close(&a)
		defer posix.close(sv[1])

		request := `{"jsonrpc":"2.0","id":1,"method":"Scene.getTree","params":{"limit":20000}}` + "\n"
		testing.expect(t, posix.send(sv[1], raw_data(request), c.size_t(len(request)), {.NOSIGNAL}) > 0)
		adapter_poll(&a)
		testing.expect(t, a.active)
		testing.expect(t, len(a.wbuf) - a.wpos > 0, "the socket buffer should have filled up")

		received: [dynamic]byte
		defer delete(received)
		chunk: [65536]byte
		for _ in 0 ..< 10000 {
			for {
				n := posix.recv(sv[1], raw_data(chunk[:]), c.size_t(len(chunk)), {})
				if n <= 0 {
					break
				}
				append(&received, ..chunk[:n])
			}
			if len(received) > 0 && received[len(received) - 1] == '\n' {
				break
			}
			adapter_poll(&a)
		}
		testing.expect_value(t, len(a.wbuf) - a.wpos, 0)
		testing.expect(t, len(received) > 500_000)
		testing.expect_value(t, received[len(received) - 1], '\n')
		// the whole response arrived intact and is a single line
		line := string(received[:len(received) - 1])
		testing.expect(t, strings.count(line, "\n") == 0)
		value, err := json.parse(transmute([]byte)line, .JSON, true)
		testing.expect_value(t, err, json.Error.None)
		defer json.destroy_value(value)
		nodes := value.(json.Object)["result"].(json.Object)["nodes"].(json.Array)
		testing.expect_value(t, len(nodes), 20000)

		// EOF from the peer: the adapter closes and goes inert
		posix.shutdown(sv[1], .RDWR)
		adapter_poll(&a)
		testing.expect(t, !a.active)
		testing.expect_value(t, a.fd, -1)
	}

	@(test)
	the_socket_is_non_blocking_and_close_on_exec :: proc(t: ^testing.T) {
		arena: virtual.Arena
		context.allocator = test_arena(t, &arena)
		defer virtual.arena_destroy(&arena)
		// connect_from_env needs a listener; check the flags through the same constants.
		fd := posix.socket(.UNIX, posix.Sock(c.int(posix.SOCK_STREAM) | SOCK_CLOEXEC | SOCK_NONBLOCK))
		testing.expect(t, fd != -1)
		defer posix.close(fd)
		testing.expect(t, posix.fcntl(fd, .GETFD) & posix.FD_CLOEXEC != 0)
		testing.expect(t, posix.fcntl(fd, .GETFL) & c.int(posix.O_NONBLOCK) != 0)
	}

	// ---- the optional methods of Phase 5 (doc/phase5.md section 6) --------------------------------

	// What the test callbacks recorded or are told to do (tests run in threads, so these are thread-local).
	Cap_Mode :: enum {
		Once, // one frame_rgba call, then true
		Skip, // no frame_rgba call, true
		Twice, // two frame_rgba calls, then true
		Fail_After, // one frame_rgba call, then false
		Fail_Without, // false without a frame_rgba call
	}

	Cap_State :: struct {
		w, h:   i32,
		pixels: []u8,
		stride: int,
		mode:   Cap_Mode,
		ok:     bool, // the result of the first frame_rgba call
		ok2:    bool, // the result of the second one
		calls:  int,
	}

	@(thread_local)
	cap_state: Cap_State

	capture_cb :: proc(f: ^Frame_Builder) -> bool {
		cap_state.calls += 1
		switch cap_state.mode {
		case .Skip:
			return true
		case .Once:
			cap_state.ok = frame_rgba(f, cap_state.w, cap_state.h, cap_state.pixels, cap_state.stride)
			return true
		case .Twice:
			cap_state.ok = frame_rgba(f, cap_state.w, cap_state.h, cap_state.pixels, cap_state.stride)
			cap_state.ok2 = frame_rgba(f, cap_state.w, cap_state.h, cap_state.pixels, cap_state.stride)
			return true
		case .Fail_After:
			cap_state.ok = frame_rgba(f, cap_state.w, cap_state.h, cap_state.pixels, cap_state.stride)
			return false
		case .Fail_Without:
			return false
		}
		return true
	}

	// The events the dispatch callback received (strings copied), and what it answers.
	@(thread_local)
	disp_seen: [dynamic]Event
	@(thread_local)
	disp_refuse_at: int // the index of the call that returns false; -1: none
	@(thread_local)
	disp_adapter: ^Adapter // when set, the callback logs through it

	dispatch_cb :: proc(e: Event) -> bool {
		copy := e
		copy.key = strings.clone(e.key)
		copy.text = strings.clone(e.text)
		append(&disp_seen, copy)
		if disp_adapter != nil {
			adapter_log(disp_adapter, .Warn, "from the callback")
		}
		return len(disp_seen) - 1 != disp_refuse_at
	}

	ext_config :: proc() -> Config {
		return Config{app_name = "ext", capture = capture_cb, dispatch = dispatch_cb, log = true}
	}

	// Sends one request, runs one poll and returns every message the poll queued.
	exchange :: proc(r: ^Rig, method: string, params := "{}") -> [dynamic]json.Object {
		r.next += 1
		line := strings.concatenate(
			{`{"jsonrpc":"2.0","id":`, itoa(r.next), `,"method":"`, method, `","params":`, params, "}\n"},
		)
		feed(&r.a, line)
		step(&r.a)
		return take(&r.a)
	}

	error_message :: proc(m: json.Object) -> string {
		e, ok := m["error"].(json.Object)
		if !ok {
			return ""
		}
		return e["message"].(json.String)
	}

	method_names :: proc(m: json.Object) -> [dynamic]string {
		names: [dynamic]string
		for v in result_of(m)["methods"].(json.Array) {
			append(&names, v.(json.String))
		}
		return names
	}

	expect_methods :: proc(t: ^testing.T, got: [dynamic]string, want: []string, loc := #caller_location) {
		ok := len(got) == len(want)
		for i in 0 ..< min(len(got), len(want)) {
			ok &&= got[i] == want[i]
		}
		testing.expectf(t, ok, "methods %v, want %v", got[:], want, loc = loc)
	}

	// A fresh temporary directory (removed by `tmp_remove`).
	tmp_dir :: proc(t: ^testing.T) -> string {
		base := "/tmp"
		if env := posix.getenv("TMPDIR"); env != nil && len(env) > 0 {
			base = string(env)
		}
		template := transmute([]byte)strings.concatenate({base, "/scryport-odin-XXXXXX", "\x00"})
		res := posix.mkdtemp(raw_data(template))
		testing.expect(t, res != nil)
		return string(res)
	}

	tmp_remove :: proc(dir: string, names: ..string) {
		for name in names {
			posix.unlink(strings.clone_to_cstring(strings.concatenate({dir, "/", name})))
		}
		posix.rmdir(strings.clone_to_cstring(dir))
	}

	file_in :: proc(dir, name: string) -> string {
		return strings.concatenate({dir, "/", name})
	}

	file_exists :: proc(path: string) -> bool {
		st: posix.stat_t
		return posix.lstat(strings.clone_to_cstring(path), &st) == .OK
	}

	read_file :: proc(path: string) -> (data: []byte, ok: bool) {
		fd := posix.open(strings.clone_to_cstring(path), {})
		if fd == -1 {
			return nil, false
		}
		defer posix.close(fd)
		out: [dynamic]byte
		chunk: [4096]byte
		for {
			n := posix.read(fd, raw_data(chunk[:]), len(chunk))
			if n <= 0 {
				break
			}
			append(&out, ..chunk[:n])
		}
		return out[:], true
	}

	write_file :: proc(path, text: string) {
		fd := posix.open(strings.clone_to_cstring(path), {.WRONLY, .CREAT}, posix.mode_t{.IRUSR, .IWUSR})
		if fd != -1 {
			posix.write(fd, raw_data(text), c.size_t(len(text)))
			posix.close(fd)
		}
	}

	numbered_bytes :: proc(n: int) -> []u8 {
		out := make([]u8, n)
		for i in 0 ..< n {
			out[i] = u8(i)
		}
		return out
	}

	capture_request :: proc(r: ^Rig, path: string) -> json.Object {
		cap_state.calls = 0
		params := strings.concatenate({`{"path":"`, path, `"}`})
		msgs := exchange(r, "Renderer.captureFrame", params)
		if len(msgs) != 1 {
			return {}
		}
		return msgs[0]
	}

	@(test)
	the_optional_methods_are_offered_only_when_configured :: proc(t: ^testing.T) {
		arena: virtual.Arena
		context.allocator = test_arena(t, &arena)
		defer virtual.arena_destroy(&arena)
		core_methods := []string {
			"Application.getInfo",
			"Renderer.getMetrics",
			"Renderer.waitFrames",
		}

		// No new field: exactly the methods of Phase 2.
		bare: Rig
		rig_start(t, &bare, Config{app_name = "bare"})
		defer rig_stop(&bare)
		expect_methods(t, method_names(call(t, &bare, "Application.getInfo")), core_methods)
		for name in ([]string{"Renderer.captureFrame", "Input.dispatchEvent", "Log.subscribe"}) {
			m := call(t, &bare, name)
			testing.expect_value(t, error_code(m), ERR_METHOD_NOT_FOUND)
			testing.expect_value(t, error_message(m), strings.concatenate({"method not found: ", name}))
		}

		// All of them, in the order of doc/phase5.md section 6.1.
		full: Rig
		cfg := full_config()
		cfg.capture = capture_cb
		cfg.dispatch = dispatch_cb
		cfg.log = true
		rig_start(t, &full, cfg, &test_state)
		defer rig_stop(&full)
		expect_methods(
			t,
			method_names(call(t, &full, "Application.getInfo")),
			{
				"Application.getInfo",
				"Runtime.getState",
				"Scene.getTree",
				"Scene.getNode",
				"Renderer.getMetrics",
				"Renderer.waitFrames",
				"Renderer.captureFrame",
				"Input.dispatchEvent",
				"Log.subscribe",
			},
		)

		// One at a time.
		only_dispatch: Rig
		rig_start(t, &only_dispatch, Config{app_name = "d", dispatch = dispatch_cb})
		defer rig_stop(&only_dispatch)
		expect_methods(
			t,
			method_names(call(t, &only_dispatch, "Application.getInfo")),
			{"Application.getInfo", "Renderer.getMetrics", "Renderer.waitFrames", "Input.dispatchEvent"},
		)
		only_log: Rig
		rig_start(t, &only_log, Config{app_name = "l", log = true})
		defer rig_stop(&only_log)
		expect_methods(
			t,
			method_names(call(t, &only_log, "Application.getInfo")),
			{"Application.getInfo", "Renderer.getMetrics", "Renderer.waitFrames", "Log.subscribe"},
		)
	}

	@(test)
	capture_frame_writes_the_pixels :: proc(t: ^testing.T) {
		arena: virtual.Arena
		context.allocator = test_arena(t, &arena)
		defer virtual.arena_destroy(&arena)
		dir := tmp_dir(t)
		defer tmp_remove(dir, "tight.rgba", "padded.rgba")
		r: Rig
		rig_start(t, &r, ext_config())
		defer rig_stop(&r)

		// Tight rows: 3 x 2 pixels.
		cap_state = {
			w      = 3,
			h      = 2,
			pixels = numbered_bytes(24),
		}
		path := file_in(dir, "tight.rgba")
		m := capture_request(&r, path)
		testing.expect_value(t, error_code(m), 0)
		res := result_of(m)
		testing.expect_value(t, res["frame"].(json.Integer), 1)
		testing.expect_value(t, res["width"].(json.Integer), 3)
		testing.expect_value(t, res["height"].(json.Integer), 2)
		testing.expect_value(t, res["format"].(json.String), "rgba8")
		testing.expect(t, cap_state.ok)
		data, ok := read_file(path)
		testing.expect(t, ok)
		testing.expect_value(t, len(data), 24)
		testing.expect(t, slice_equal(data, cap_state.pixels))
		st: posix.stat_t
		testing.expect(t, posix.stat(strings.clone_to_cstring(path), &st) == .OK)
		testing.expect(t, .IRUSR in st.st_mode && .IWUSR in st.st_mode)
		testing.expect_value(t, st.st_mode & (posix.S_IRWXG + posix.S_IRWXO), posix.mode_t{})

		// An explicit stride: 2 x 3 pixels, rows 12 bytes apart; the padding is not written. The buffer
		// ends with the last row (12 * 2 + 8 bytes).
		cap_state = {
			w      = 2,
			h      = 3,
			pixels = numbered_bytes(32),
			stride = 12,
		}
		path = file_in(dir, "padded.rgba")
		m = capture_request(&r, path)
		testing.expect_value(t, error_code(m), 0)
		testing.expect_value(t, result_of(m)["frame"].(json.Integer), 2)
		data, ok = read_file(path)
		testing.expect(t, ok)
		want := make([dynamic]u8)
		for y in 0 ..< 3 {
			append(&want, ..cap_state.pixels[y * 12:][:8])
		}
		testing.expect_value(t, len(data), 24)
		testing.expect(t, slice_equal(data, want[:]))
	}

	slice_equal :: proc(a, b: []u8) -> bool {
		if len(a) != len(b) {
			return false
		}
		for i in 0 ..< len(a) {
			if a[i] != b[i] {
				return false
			}
		}
		return true
	}

	@(test)
	capture_frame_never_writes_over_an_existing_file :: proc(t: ^testing.T) {
		arena: virtual.Arena
		context.allocator = test_arena(t, &arena)
		defer virtual.arena_destroy(&arena)
		dir := tmp_dir(t)
		defer tmp_remove(dir, "keep.rgba", "link.rgba")
		r: Rig
		rig_start(t, &r, ext_config())
		defer rig_stop(&r)
		cap_state = {
			w      = 1,
			h      = 1,
			pixels = numbered_bytes(4),
		}

		keep := file_in(dir, "keep.rgba")
		write_file(keep, "keep")
		m := capture_request(&r, keep)
		testing.expect_value(t, error_code(m), ERR_APP_FAILED)
		testing.expect_value(t, error_message(m), "the frame could not be written: File exists")
		data, _ := read_file(keep)
		testing.expect_value(t, string(data), "keep")

		// A symlink, whatever it points at, is not followed.
		link := file_in(dir, "link.rgba")
		testing.expect(t, posix.symlink(strings.clone_to_cstring(keep), strings.clone_to_cstring(link)) == .OK)
		m = capture_request(&r, link)
		testing.expect_value(t, error_code(m), ERR_APP_FAILED)
		testing.expect(t, strings.has_prefix(error_message(m), "the frame could not be written: "))
		data, _ = read_file(keep)
		testing.expect_value(t, string(data), "keep")

		// A missing directory.
		m = capture_request(&r, file_in(dir, "nope/f.rgba"))
		testing.expect_value(t, error_code(m), ERR_APP_FAILED)
		testing.expect_value(t, error_message(m), "the frame could not be written: No such file or directory")
	}

	@(test)
	capture_frame_failures_leave_no_file :: proc(t: ^testing.T) {
		arena: virtual.Arena
		context.allocator = test_arena(t, &arena)
		defer virtual.arena_destroy(&arena)
		dir := tmp_dir(t)
		defer tmp_remove(dir, "f.rgba")
		r: Rig
		rig_start(t, &r, ext_config())
		defer rig_stop(&r)
		path := file_in(dir, "f.rgba")

		Case :: struct {
			name:    string,
			state:   Cap_State,
			message: string,
		}
		pixels4 := numbered_bytes(4)
		cases := []Case {
			{"zero width", {w = 0, h = 1, pixels = pixels4}, MSG_FRAME_INVALID},
			{"zero height", {w = 1, h = 0, pixels = pixels4}, MSG_FRAME_INVALID},
			{"negative width", {w = -1, h = 1, pixels = pixels4}, MSG_FRAME_INVALID},
			{"too many pixels", {w = 8193, h = 8193, pixels = pixels4}, MSG_FRAME_TOO_LARGE},
			{"a huge width", {w = max(i32), h = max(i32), pixels = pixels4}, MSG_FRAME_TOO_LARGE},
			{"stride below a row", {w = 2, h = 2, pixels = numbered_bytes(32), stride = 4}, MSG_FRAME_INVALID},
			{"negative stride", {w = 1, h = 2, pixels = numbered_bytes(32), stride = -4}, MSG_FRAME_INVALID},
			{"buffer too short", {w = 2, h = 3, pixels = numbered_bytes(31), stride = 12}, MSG_FRAME_INVALID},
			{"tight buffer too short", {w = 2, h = 2, pixels = numbered_bytes(15)}, MSG_FRAME_INVALID},
			{"a huge stride", {w = 1, h = 4, pixels = numbered_bytes(64), stride = max(int) / 2}, MSG_FRAME_INVALID},
			{"no pixels", {w = 1, h = 1}, MSG_FRAME_FAILED},
			{"no frame_rgba call", {mode = .Skip}, MSG_FRAME_FAILED},
			{"callback false without a frame", {mode = .Fail_Without}, MSG_FRAME_FAILED},
			{"callback false after a frame", {w = 1, h = 1, pixels = pixels4, mode = .Fail_After}, MSG_FRAME_FAILED},
			{"a second frame_rgba call", {w = 1, h = 1, pixels = pixels4, mode = .Twice}, MSG_FRAME_FAILED},
		}
		for c in cases {
			cap_state = c.state
			m := capture_request(&r, path)
			testing.expectf(t, error_code(m) == ERR_APP_FAILED, "%s: code %d", c.name, error_code(m))
			testing.expectf(t, error_message(m) == c.message, "%s: message '%s'", c.name, error_message(m))
			testing.expectf(t, !file_exists(path), "%s: the file is left behind", c.name)
			testing.expectf(t, cap_state.calls == 1, "%s: %d callback calls", c.name, cap_state.calls)
		}

		// The adapter is still fine afterwards.
		cap_state = {
			w      = 1,
			h      = 1,
			pixels = pixels4,
		}
		m := capture_request(&r, path)
		testing.expect_value(t, error_code(m), 0)
		testing.expect(t, file_exists(path))
	}

	@(test)
	capture_frame_checks_its_parameters :: proc(t: ^testing.T) {
		arena: virtual.Arena
		context.allocator = test_arena(t, &arena)
		defer virtual.arena_destroy(&arena)
		r: Rig
		rig_start(t, &r, ext_config())
		defer rig_stop(&r)
		cap_state = {
			w      = 1,
			h      = 1,
			pixels = numbered_bytes(4),
		}
		for params in ([]string{`{}`, `{"path":5}`, `{"path":null}`, `{"path":["a"]}`}) {
			m := call(t, &r, "Renderer.captureFrame", params)
			testing.expect_value(t, error_code(m), ERR_INVALID_PARAMS)
			testing.expect_value(t, error_message(m), "'path' must be a string")
		}
		m := call(t, &r, "Renderer.captureFrame", `{"path":"/tmp/a\u0000b"}`)
		testing.expect_value(t, error_code(m), ERR_INVALID_PARAMS)
		testing.expect_value(t, error_message(m), "'path' must not contain a NUL byte")
		testing.expect_value(t, cap_state.calls, 0) // the application was not asked

		// frame_rgba outside a capture callback does nothing.
		testing.expect(t, !frame_rgba(nil, 1, 1, cap_state.pixels))
		idle: Frame_Builder
		testing.expect(t, !frame_rgba(&idle, 1, 1, cap_state.pixels))
	}

	@(test)
	log_entries_queued_before_the_subscription_follow_its_response :: proc(t: ^testing.T) {
		arena: virtual.Arena
		context.allocator = test_arena(t, &arena)
		defer virtual.arena_destroy(&arena)
		r: Rig
		rig_start(t, &r, ext_config())
		defer rig_stop(&r)

		adapter_log(&r.a, .Debug, "one")
		step(&r.a)
		step(&r.a)
		adapter_log(&r.a, .Warn, "tw\"o\n")
		adapter_log(&r.a, Log_Level(9), "three") // not a level: info
		adapter_log(&r.a, .Error, "four")
		testing.expect_value(t, len(take(&r.a)), 0) // nothing is sent before the subscription

		msgs := exchange(&r, "Log.subscribe")
		testing.expect_value(t, len(msgs), 5)
		testing.expect_value(t, msgs[0]["id"].(json.Integer), 1)
		testing.expect_value(t, result_of(msgs[0])["frame"].(json.Integer), 3)
		Want :: struct {
			frame:   i64,
			level:   string,
			message: string,
		}
		want := []Want{{0, "debug", "one"}, {2, "warn", "tw\"o\n"}, {2, "info", "three"}, {2, "error", "four"}}
		for w, i in want {
			m := msgs[i + 1]
			testing.expect(t, "id" not_in m)
			testing.expect_value(t, m["jsonrpc"].(json.String), "2.0")
			testing.expect_value(t, m["method"].(json.String), "Log.entryAdded")
			p := m["params"].(json.Object)
			testing.expect_value(t, p["frame"].(json.Integer), json.Integer(w.frame))
			testing.expect_value(t, p["level"].(json.String), w.level)
			testing.expect_value(t, p["message"].(json.String), w.message)
			testing.expect(t, "dropped" not_in p)
		}

		// Subscribing again changes nothing; later entries go out in the poll that follows them.
		adapter_log(&r.a, .Info, "five")
		msgs = exchange(&r, "Log.subscribe")
		testing.expect_value(t, len(msgs), 2)
		testing.expect_value(t, result_of(msgs[0])["frame"].(json.Integer), 4)
		testing.expect_value(t, msgs[1]["params"].(json.Object)["message"].(json.String), "five")
		testing.expect_value(t, msgs[1]["params"].(json.Object)["frame"].(json.Integer), 3)
		step(&r.a)
		testing.expect_value(t, len(take(&r.a)), 0)
	}

	@(test)
	log_sends_at_most_256_entries_per_poll :: proc(t: ^testing.T) {
		arena: virtual.Arena
		context.allocator = test_arena(t, &arena)
		defer virtual.arena_destroy(&arena)
		r: Rig
		rig_start(t, &r, ext_config())
		defer rig_stop(&r)
		for i in 0 ..< 600 {
			adapter_log(&r.a, .Info, itoa(i))
		}
		msgs := exchange(&r, "Log.subscribe")
		testing.expect_value(t, len(msgs), 1 + 256)
		step(&r.a)
		testing.expect_value(t, len(take(&r.a)), 256)
		step(&r.a)
		rest := take(&r.a)
		testing.expect_value(t, len(rest), 600 - 512)
		testing.expect_value(t, rest[0]["params"].(json.Object)["message"].(json.String), "512")
		testing.expect_value(t, rest[len(rest) - 1]["params"].(json.Object)["message"].(json.String), "599")
		testing.expect_value(t, len(r.a.logq) - r.a.log_head, 0)
	}

	@(test)
	log_queue_holds_1000_entries_and_counts_the_dropped_ones :: proc(t: ^testing.T) {
		arena: virtual.Arena
		context.allocator = test_arena(t, &arena)
		defer virtual.arena_destroy(&arena)
		r: Rig
		rig_start(t, &r, ext_config())
		defer rig_stop(&r)
		for i in 0 ..< 1005 {
			adapter_log(&r.a, .Info, itoa(i))
		}
		testing.expect_value(t, len(r.a.logq) - r.a.log_head, 1000)
		msgs := exchange(&r, "Log.subscribe")
		testing.expect_value(t, len(msgs), 257)
		// There is room again: the first entry queued after the overflow carries the count.
		adapter_log(&r.a, .Info, "late")
		adapter_log(&r.a, .Info, "later")
		seen := make([dynamic]json.Object)
		append(&seen, ..msgs[1:])
		for _ in 0 ..< 5 {
			step(&r.a)
			append(&seen, ..take(&r.a)[:])
		}
		testing.expect_value(t, len(seen), 1002)
		for m, i in seen {
			p := m["params"].(json.Object)
			switch i {
			case 1000:
				testing.expect_value(t, p["message"].(json.String), "late")
				testing.expect_value(t, p["dropped"].(json.Integer), 5)
			case:
				testing.expect(t, "dropped" not_in p)
				if i < 1000 {
					testing.expect_value(t, p["message"].(json.String), itoa(i))
				}
			}
		}
		// A second overflow is counted again from zero.
		for i in 0 ..< 1003 {
			adapter_log(&r.a, .Info, itoa(i))
		}
		step(&r.a)
		testing.expect_value(t, len(take(&r.a)), 256)
		adapter_log(&r.a, .Info, "after")
		for _ in 0 ..< 5 {
			step(&r.a)
		}
		last := take(&r.a)
		testing.expect_value(t, last[len(last) - 1]["params"].(json.Object)["dropped"].(json.Integer), 3)
	}

	@(test)
	log_messages_are_cut_at_65536_bytes_and_cleaned :: proc(t: ^testing.T) {
		arena: virtual.Arena
		context.allocator = test_arena(t, &arena)
		defer virtual.arena_destroy(&arena)
		r: Rig
		rig_start(t, &r, ext_config())
		defer rig_stop(&r)
		a := strings.repeat("a", 65535)
		adapter_log(&r.a, .Info, strings.repeat("a", 65536)) // exactly at the limit: unchanged
		adapter_log(&r.a, .Info, strings.concatenate({strings.repeat("a", 65536), "b"}))
		adapter_log(&r.a, .Info, strings.concatenate({a, "é"})) // the cut would split the 2 bytes
		adapter_log(&r.a, .Info, strings.concatenate({strings.repeat("a", 65533), "あ", "zz"})) // 3 bytes ending at 65536
		adapter_log(&r.a, .Info, strings.concatenate({strings.repeat("a", 65534), "あ"})) // 3 bytes, split by the cut
		adapter_log(&r.a, .Info, "a\xffb\xc3")
		adapter_log(&r.a, .Info, "")
		msgs := exchange(&r, "Log.subscribe")
		testing.expect_value(t, len(msgs), 8)
		message :: proc(m: json.Object) -> string {
			return m["params"].(json.Object)["message"].(json.String)
		}
		testing.expect_value(t, len(message(msgs[1])), 65536)
		testing.expect_value(t, message(msgs[2]), strings.concatenate({strings.repeat("a", 65536), "…"}))
		testing.expect_value(t, message(msgs[3]), strings.concatenate({a, "…"}))
		testing.expect_value(t, message(msgs[4]), strings.concatenate({strings.repeat("a", 65533), "あ", "…"}))
		testing.expect_value(t, message(msgs[5]), strings.concatenate({strings.repeat("a", 65534), "…"}))
		testing.expect_value(t, message(msgs[6]), "a�b�")
		testing.expect_value(t, message(msgs[7]), "")
	}

	@(test)
	log_does_nothing_when_the_adapter_is_off :: proc(t: ^testing.T) {
		arena: virtual.Arena
		context.allocator = test_arena(t, &arena)
		defer virtual.arena_destroy(&arena)

		// Config.log is false: nothing is kept and Log.subscribe is not offered.
		off: Rig
		rig_start(t, &off, Config{app_name = "off", capture = capture_cb})
		defer rig_stop(&off)
		adapter_log(&off.a, .Info, "x")
		testing.expect_value(t, len(off.a.logq), 0)
		testing.expect_value(t, error_code(call(t, &off, "Log.subscribe")), ERR_METHOD_NOT_FOUND)

		// The public procedure with the adapter never initialised.
		log(.Info, "x")
		testing.expect_value(t, len(global.logq), 0)

		// After the connection was lost (or the adapter was shut down).
		on: Rig
		rig_start(t, &on, ext_config())
		defer rig_stop(&on)
		adapter_log(&on.a, .Info, "kept until the loss")
		testing.expect_value(t, len(on.a.logq), 1)
		connection_lost(&on.a)
		adapter_log(&on.a, .Info, "x")
		testing.expect_value(t, len(on.a.logq), 0)
		step(&on.a)
		adapter_close(&on.a)
		adapter_log(&on.a, .Info, "x")
		testing.expect_value(t, len(on.a.logq), 0)
	}

	// The unsent bytes are checked before every entry: an entry full of control characters is six
	// times as large as its message, so 256 of them would pass the 64 MiB limit that ends the connection.
	@(test)
	log_stops_when_one_mebibyte_is_unsent :: proc(t: ^testing.T) {
		arena: virtual.Arena
		context.allocator = test_arena(t, &arena)
		defer virtual.arena_destroy(&arena)
		r: Rig
		rig_start(t, &r, ext_config())
		defer rig_stop(&r)
		padding := strings.repeat("\x01", 65530)
		numbered :: proc(i: int, padding: string) -> string {
			digits := itoa(1000000 + i)
			return strings.concatenate({digits[1:], padding}) // 6 digits, then the padding: 65,536 bytes
		}
		for i in 0 ..< 20 {
			adapter_log(&r.a, .Info, numbered(i, padding))
		}
		feed(&r.a, `{"jsonrpc":"2.0","id":1,"method":"Log.subscribe","params":{}}` + "\n")
		step(&r.a)
		unsent := len(r.a.wbuf) - r.a.wpos
		// Each entry takes about 393,300 bytes: the third one is the first to start above 1 MiB.
		testing.expect(t, unsent >= LOG_BACKLOG_LIMIT)
		testing.expect(t, unsent < LOG_BACKLOG_LIMIT + 400_000, "more entries went out than the limit allows")
		testing.expect_value(t, len(r.a.logq) - r.a.log_head, 17)
		first := take(&r.a)
		testing.expect_value(t, len(first), 1 + 3)

		// Nothing is lost: the rest follows once the backlog is gone.
		count := 0
		for _ in 0 ..< 20 {
			step(&r.a)
			unsent = len(r.a.wbuf) - r.a.wpos
			testing.expect(t, unsent < LOG_BACKLOG_LIMIT + 400_000)
			for m in take(&r.a) {
				message := m["params"].(json.Object)["message"].(json.String)
				testing.expect_value(t, message, numbered(3 + count, padding))
				count += 1
			}
		}
		testing.expect_value(t, count, 17)
		testing.expect(t, r.a.active)
	}

	@(test)
	dispatch_event_delivers_the_events_in_order :: proc(t: ^testing.T) {
		arena: virtual.Arena
		context.allocator = test_arena(t, &arena)
		defer virtual.arena_destroy(&arena)
		r: Rig
		rig_start(t, &r, ext_config())
		defer rig_stop(&r)
		disp_seen = nil
		disp_refuse_at = -1
		disp_adapter = nil
		m := call(
			t,
			&r,
			"Input.dispatchEvent",
			`{"events":[{"type":"pointer_move","x":-5,"y":2147483647},{"type":"pointer_down","x":250,"y":240,"button":"left"},{"type":"pointer_up","x":250,"y":240,"button":"right","extra":[1,2]},{"type":"wheel","x":1,"y":2,"dx":-3,"dy":4,"key":"ignored"},{"type":"key_down","key":"Return","text":"ignored"},{"type":"key_up","key":"Control_L"},{"type":"text","text":"日本語 \"q\"\n"},{"type":"text","text":""},{"type":"pointer_down","x":0,"y":0,"button":"middle"}]}`,
		)
		testing.expect_value(t, error_code(m), 0)
		testing.expect_value(t, result_of(m)["frame"].(json.Integer), 1)
		testing.expect_value(t, result_of(m)["events"].(json.Integer), 9)
		want := []Event {
			{type = .Pointer_Move, x = -5, y = 2147483647},
			{type = .Pointer_Down, x = 250, y = 240, button = .Left},
			{type = .Pointer_Up, x = 250, y = 240, button = .Right},
			{type = .Wheel, x = 1, y = 2, dx = -3, dy = 4},
			{type = .Key_Down, key = "Return"},
			{type = .Key_Up, key = "Control_L"},
			{type = .Text, text = "日本語 \"q\"\n"},
			{type = .Text},
			{type = .Pointer_Down, button = .Middle},
		}
		testing.expect_value(t, len(disp_seen), len(want))
		for w, i in want {
			if i < len(disp_seen) {
				testing.expectf(t, disp_seen[i] == w, "event %d: got %v, want %v", i, disp_seen[i], w)
			}
		}

		// 64 events are fine, 65 and none are not.
		disp_seen = nil
		events := strings.repeat(`{"type":"pointer_move","x":1,"y":1},`, 63)
		m = call(t, &r, "Input.dispatchEvent", strings.concatenate({`{"events":[`, events, `{"type":"text","text":"z"}]}`}))
		testing.expect_value(t, result_of(m)["events"].(json.Integer), 64)
		testing.expect_value(t, len(disp_seen), 64)
		disp_seen = nil
		for params in ([]string {
				`{"events":[]}`,
				`{}`,
				`null`,
				`{"events":{}}`,
				`{"events":"x"}`,
				strings.concatenate({`{"events":[`, events, `{"type":"text","text":"y"},{"type":"text","text":"z"}]}`}),
			}) {
			m = call(t, &r, "Input.dispatchEvent", params)
			testing.expect_value(t, error_code(m), ERR_INVALID_PARAMS)
			testing.expect_value(t, error_message(m), "'events' must be an array of 1 to 64 events")
		}
		testing.expect_value(t, len(disp_seen), 0)
	}

	@(test)
	dispatch_event_checks_every_event_before_delivering_any :: proc(t: ^testing.T) {
		arena: virtual.Arena
		context.allocator = test_arena(t, &arena)
		defer virtual.arena_destroy(&arena)
		r: Rig
		rig_start(t, &r, ext_config())
		defer rig_stop(&r)
		disp_seen = nil
		disp_refuse_at = -1
		disp_adapter = nil
		Case :: struct {
			event:   string,
			message: string,
		}
		int_range := "from -2147483648 to 2147483647"
		long_type := strings.repeat("x", 300)
		cases := []Case {
			{`5`, "event 1: must be an object"},
			{`null`, "event 1: must be an object"},
			{`{}`, "event 1: 'type' must be a string"},
			{`{"type":3}`, "event 1: 'type' must be a string"},
			{`{"type":"zoom"}`, "event 1: unknown type 'zoom'"},
			{`{"type":"Text"}`, "event 1: unknown type 'Text'"},
			{`{"type":"pointer_move","y":1}`, strings.concatenate({"event 1: 'x' must be an integer ", int_range})},
			{`{"type":"pointer_move","x":1}`, strings.concatenate({"event 1: 'y' must be an integer ", int_range})},
			{`{"type":"pointer_move","x":1.5,"y":1}`, strings.concatenate({"event 1: 'x' must be an integer ", int_range})},
			{`{"type":"pointer_move","x":"1","y":1}`, strings.concatenate({"event 1: 'x' must be an integer ", int_range})},
			{`{"type":"pointer_move","x":2147483648,"y":1}`, strings.concatenate({"event 1: 'x' must be an integer ", int_range})},
			{`{"type":"pointer_move","x":1,"y":-2147483649}`, strings.concatenate({"event 1: 'y' must be an integer ", int_range})},
			{`{"type":"pointer_move","x":1,"y":99999999999999999999}`, strings.concatenate({"event 1: 'y' must be an integer ", int_range})},
			{`{"type":"pointer_down","x":1,"y":1}`, "event 1: 'button' must be left, middle or right"},
			{`{"type":"pointer_up","x":1,"y":1,"button":"Left"}`, "event 1: 'button' must be left, middle or right"},
			{`{"type":"pointer_up","x":1,"y":1,"button":1}`, "event 1: 'button' must be left, middle or right"},
			{`{"type":"wheel","x":1,"y":1,"dx":1}`, strings.concatenate({"event 1: 'dy' must be an integer ", int_range})},
			{`{"type":"wheel","x":1,"y":1,"dy":1}`, strings.concatenate({"event 1: 'dx' must be an integer ", int_range})},
			{`{"type":"key_down"}`, "event 1: 'key' must be a non-empty string"},
			{`{"type":"key_up","key":""}`, "event 1: 'key' must be a non-empty string"},
			{`{"type":"key_up","key":7}`, "event 1: 'key' must be a non-empty string"},
			{`{"type":"key_down","key":"a\u0000b"}`, "event 1: 'key' must not contain a NUL byte"},
			{`{"type":"text"}`, "event 1: 'text' must be a string"},
			{`{"type":"text","text":true}`, "event 1: 'text' must be a string"},
			{`{"type":"text","text":"a\u0000"}`, "event 1: 'text' must not contain a NUL byte"},
			{
				strings.concatenate({`{"type":"`, long_type, `"}`}),
				strings.concatenate({"event 1: unknown type '", strings.repeat("x", 256), "…'"}),
			},
		}
		for c in cases {
			params := strings.concatenate({`{"events":[{"type":"text","text":"first"},`, c.event, `]}`})
			m := call(t, &r, "Input.dispatchEvent", params)
			testing.expectf(t, error_code(m) == ERR_INVALID_PARAMS, "%s: code %d", c.event, error_code(m))
			testing.expectf(t, error_message(m) == c.message, "%s: message '%s'", c.event, error_message(m))
			testing.expectf(t, "data" not_in m["error"].(json.Object), "%s: has data", c.event)
		}
		testing.expect_value(t, len(disp_seen), 0) // the valid first event was never delivered

		// The index in the message is the index in the array.
		m := call(t, &r, "Input.dispatchEvent", `{"events":[{"type":"text","text":"a"},{"type":"text","text":"b"},{"type":"wheel"}]}`)
		testing.expect_value(t, error_message(m), strings.concatenate({"event 2: 'x' must be an integer ", int_range}))
	}

	@(test)
	dispatch_event_stops_at_the_first_event_the_application_refuses :: proc(t: ^testing.T) {
		arena: virtual.Arena
		context.allocator = test_arena(t, &arena)
		defer virtual.arena_destroy(&arena)
		r: Rig
		rig_start(t, &r, ext_config())
		defer rig_stop(&r)
		disp_seen = nil
		disp_refuse_at = 1
		disp_adapter = nil
		m := call(
			t,
			&r,
			"Input.dispatchEvent",
			`{"events":[{"type":"pointer_move","x":1,"y":2},{"type":"pointer_up","x":1,"y":2,"button":"left"},{"type":"text","text":"never"}]}`,
		)
		testing.expect_value(t, error_code(m), ERR_APP_FAILED)
		testing.expect_value(t, error_message(m), "the application did not handle event 1 (pointer_up)")
		testing.expect_value(t, m["error"].(json.Object)["data"].(json.Object)["index"].(json.Integer), 1)
		testing.expect_value(t, len(disp_seen), 2) // the first event stays delivered, the third is not
		testing.expect_value(t, disp_seen[0].type, Event_Type.Pointer_Move)
		testing.expect_value(t, disp_seen[1].type, Event_Type.Pointer_Up)

		// The first event refused: index 0 is still data.
		disp_seen = nil
		disp_refuse_at = 0
		m = call(t, &r, "Input.dispatchEvent", `{"events":[{"type":"key_down","key":"a"}]}`)
		testing.expect_value(t, error_message(m), "the application did not handle event 0 (key_down)")
		testing.expect_value(t, m["error"].(json.Object)["data"].(json.Object)["index"].(json.Integer), 0)

		// Other errors do not carry data after one that did.
		m = call(t, &r, "Input.dispatchEvent", `{}`)
		testing.expect(t, "data" not_in m["error"].(json.Object))
	}

	@(test)
	log_from_inside_a_callback_goes_out_in_the_same_poll :: proc(t: ^testing.T) {
		arena: virtual.Arena
		context.allocator = test_arena(t, &arena)
		defer virtual.arena_destroy(&arena)
		r: Rig
		rig_start(t, &r, ext_config())
		defer rig_stop(&r)
		disp_seen = nil
		disp_refuse_at = -1
		disp_adapter = &r.a
		defer disp_adapter = nil
		msgs := exchange(&r, "Log.subscribe")
		testing.expect_value(t, len(msgs), 1)
		msgs = exchange(&r, "Input.dispatchEvent", `{"events":[{"type":"text","text":"a"}]}`)
		testing.expect_value(t, len(msgs), 2)
		testing.expect_value(t, msgs[0]["id"].(json.Integer), 2) // the response comes first
		testing.expect_value(t, msgs[1]["method"].(json.String), "Log.entryAdded")
		p := msgs[1]["params"].(json.Object)
		testing.expect_value(t, p["message"].(json.String), "from the callback")
		testing.expect_value(t, p["level"].(json.String), "warn")
		testing.expect_value(t, p["frame"].(json.Integer), 2)
	}

} else {

	// Disabled build: keep the imports used.
	_ :: runtime.Allocator
	_ :: c.int
	_ :: json.Value
	_ :: virtual.Arena
	_ :: strings.Builder
	_ :: posix.FD
	_ :: testing.T

}
