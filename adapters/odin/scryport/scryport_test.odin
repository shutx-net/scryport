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
