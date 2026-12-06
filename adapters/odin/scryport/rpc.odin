package scryport

import "base:runtime"
import "core:encoding/json"
import "core:reflect"
import "core:strings"
import "core:unicode/utf8"

when SCRYPORT_ADAPTER {

	PROTOCOL_VERSION :: 1
	ADAPTER_NAME :: "scryport-odin"
	ADAPTER_VERSION :: "0.1.0"
	MAX_WAIT_FRAMES :: 600

	ERR_PARSE :: -32700
	ERR_INVALID_REQUEST :: -32600
	ERR_METHOD_NOT_FOUND :: -32601
	ERR_INVALID_PARAMS :: -32602
	ERR_INTERNAL :: -32603
	ERR_APP_FAILED :: -32000
	ERR_NODE_NOT_FOUND :: -32001

	// The message of the -32000 error that replaces a response over the line cap (MAX_LINE).
	RESULT_TOO_LARGE :: "result exceeds the 16 MiB message limit"

	// The methods in the order Application.getInfo lists them.
	METHODS := [?]string {
		"Application.getInfo",
		"Runtime.getState",
		"Scene.getTree",
		"Scene.getNode",
		"Renderer.getMetrics",
		"Renderer.waitFrames",
	}

	// code == 0: no error.
	Rpc_Error :: struct {
		code:    int,
		message: string,
	}

	@(private)
	invalid_params :: proc(message: string) -> Rpc_Error {
		return Rpc_Error{ERR_INVALID_PARAMS, message}
	}

	@(private)
	implemented :: proc(a: ^Adapter, method: string) -> bool {
		switch method {
		case "Application.getInfo", "Renderer.getMetrics", "Renderer.waitFrames":
			return true
		case "Runtime.getState":
			return a.has_state
		case "Scene.getTree", "Scene.getNode":
			return a.scene != nil
		}
		return false
	}

	// ---- encoding helpers ------------------------------------------------------------------------

	// json.marshal does not follow pointers, so a pointer is dereferenced first. Only `alloc` is used
	// for memory. Returns "null" for a nil pointer. Not ok when the value cannot be encoded or the
	// encoding is not valid UTF-8 (a protocol message must be).
	@(private)
	marshal_any :: proc(v: any, alloc: runtime.Allocator) -> (data: []byte, ok: bool) {
		context.allocator = alloc
		value := v
		if value != nil {
			info := runtime.type_info_base(type_info_of(value.id))
			if _, is_pointer := info.variant.(runtime.Type_Info_Pointer); is_pointer {
				if (^rawptr)(value.data)^ == nil {
					null_text := make([]byte, 4, alloc)
					copy(null_text, "null")
					return null_text, true
				}
				value = reflect.deref(value)
			}
		}
		err: json.Marshal_Error
		data, err = json.marshal(value, {}, alloc)
		return data, err == nil && utf8.valid_string(string(data))
	}

	// Handed to the application's metrics procedure.
	Metrics_Builder :: struct {
		alloc:  runtime.Allocator,
		sb:     strings.Builder,
		count:  int,
		failed: bool,
	}

	@(private)
	builder_metric :: proc(b: ^Metrics_Builder, name: string, value: any) {
		if b.failed {
			return
		}
		data, ok := marshal_any(value, b.alloc)
		if !ok || len(data) == 0 {
			b.failed = true
			return
		}
		if b.count > 0 {
			strings.write_byte(&b.sb, ',')
		}
		b.count += 1
		write_json_string(&b.sb, name)
		strings.write_byte(&b.sb, ':')
		strings.write_string(&b.sb, string(data))
	}

	HEX_DIGITS :: "0123456789abcdef"

	// A JSON string literal. Invalid UTF-8 is replaced with U+FFFD so the line stays valid JSON.
	@(private)
	write_json_string :: proc(sb: ^strings.Builder, s: string) {
		strings.write_byte(sb, '"')
		digits := HEX_DIGITS
		i := 0
		for i < len(s) {
			ch := s[i]
			switch {
			case ch == '"':
				strings.write_string(sb, `\"`)
			case ch == '\\':
				strings.write_string(sb, `\\`)
			case ch == '\n':
				strings.write_string(sb, `\n`)
			case ch == '\r':
				strings.write_string(sb, `\r`)
			case ch == '\t':
				strings.write_string(sb, `\t`)
			case ch < 0x20 || ch == 0x7f:
				strings.write_string(sb, `\u00`)
				strings.write_byte(sb, digits[ch >> 4])
				strings.write_byte(sb, digits[ch & 15])
			case ch < 0x80:
				strings.write_byte(sb, ch)
			case:
				r, width := utf8.decode_rune_in_string(s[i:])
				if r == utf8.RUNE_ERROR && width == 1 {
					strings.write_string(sb, `�`)
				} else {
					strings.write_string(sb, s[i:i + width])
				}
				i += width
				continue
			}
			i += 1
		}
		strings.write_byte(sb, '"')
	}

	// The request id as JSON text. False for an id that is not a string, number or null.
	@(private)
	write_id :: proc(sb: ^strings.Builder, id: json.Value) -> bool {
		#partial switch v in id {
		case json.Integer:
			strings.write_int(sb, int(v))
		case json.Float:
			strings.write_float(sb, v, 'g', -1, 64)
		case json.String:
			write_json_string(sb, v)
		case json.Null:
			strings.write_string(sb, "null")
		case:
			return false
		}
		return true
	}

	// A finite number for the metrics (NaN and infinity are not JSON).
	@(private)
	finite :: proc(x: f64) -> f64 {
		if x != x || x > 1e300 || x < -1e300 {
			return 0
		}
		return x
	}

	@(private)
	write_ms :: proc(sb: ^strings.Builder, ms: f64) {
		strings.write_float(sb, finite(ms), 'f', 2, 64)
	}

	// ---- responses -------------------------------------------------------------------------------

	@(private)
	send_result :: proc(a: ^Adapter, id_json: string, result: string) {
		sb := strings.builder_make(scratch_allocator(a))
		strings.write_string(&sb, `{"jsonrpc":"2.0","id":`)
		strings.write_string(&sb, id_json)
		strings.write_string(&sb, `,"result":`)
		strings.write_string(&sb, result)
		strings.write_byte(&sb, '}')
		if strings.builder_len(sb) + 1 > MAX_LINE {
			// The supervisor ends the connection on a longer line, and the adapter never
			// reconnects: answer with an error instead.
			send_error(a, id_json, {ERR_APP_FAILED, RESULT_TOO_LARGE})
			return
		}
		queue_line(a, strings.to_string(sb))
	}

	@(private)
	send_error :: proc(a: ^Adapter, id_json: string, err: Rpc_Error) {
		sb := strings.builder_make(scratch_allocator(a))
		strings.write_string(&sb, `{"jsonrpc":"2.0","id":`)
		strings.write_string(&sb, id_json)
		strings.write_string(&sb, `,"error":{"code":`)
		strings.write_int(&sb, err.code)
		strings.write_string(&sb, `,"message":`)
		write_json_string(&sb, err.message)
		strings.write_string(&sb, `}}`)
		queue_line(a, strings.to_string(sb))
	}

	// ---- requests --------------------------------------------------------------------------------

	// Handles one request line: validates it, and queues the response (a waitFrames response is
	// queued by a later poll). Notifications (no id) get no response.
	@(private)
	handle_line :: proc(a: ^Adapter, line: []byte) {
		alloc := scratch_allocator(a)
		value, parse_err := json.parse(line, .JSON, true, alloc)
		if parse_err != .None {
			send_error(a, "null", {ERR_PARSE, "parse error"})
			return
		}
		obj, is_object := value.(json.Object)
		if !is_object {
			send_error(a, "null", {ERR_INVALID_REQUEST, "invalid request"})
			return
		}
		version, has_version := obj["jsonrpc"].(json.String)
		method, has_method := obj["method"].(json.String)
		id_value, has_id := obj["id"]
		valid := has_version && version == "2.0" && has_method

		id_sb := strings.builder_make(alloc)
		id_ok := !has_id || write_id(&id_sb, id_value)
		id_json := strings.to_string(id_sb) if has_id && id_ok else "null"
		if !valid || !id_ok {
			send_error(a, id_json, {ERR_INVALID_REQUEST, "invalid request"})
			return
		}
		if !has_id {
			return // a notification gets no response
		}

		params: json.Object
		switch p in obj["params"] {
		case json.Object:
			params = p
		case json.Null:
		case json.Integer, json.Float, json.Boolean, json.String, json.Array:
			send_error(a, id_json, invalid_params("params must be an object"))
			return
		case:
		// absent
		}

		if !implemented(a, method) {
			send_error(a, id_json, {ERR_METHOD_NOT_FOUND, strings.concatenate({"method not found: ", method}, alloc)})
			return
		}
		if method == "Renderer.waitFrames" {
			count, err := parse_wait_count(params)
			if err.code != 0 {
				send_error(a, id_json, err)
				return
			}
			append(&a.pending, Pending_Wait{due = a.frame + u64(count), id = strings.clone(id_json, persistent())})
			return
		}

		result := strings.builder_make(alloc)
		err := dispatch(a, method, params, &result)
		if err.code != 0 {
			send_error(a, id_json, err)
		} else {
			send_result(a, id_json, strings.to_string(result))
		}
	}

	@(private)
	parse_wait_count :: proc(params: json.Object) -> (count: int, err: Rpc_Error) {
		n, is_int := params["count"].(json.Integer)
		if !is_int || n < 1 || n > MAX_WAIT_FRAMES {
			return 0, invalid_params("'count' must be an integer from 1 to 600")
		}
		return int(n), {}
	}

	// Runs one immediately answered method and writes its result object to `out`.
	@(private)
	dispatch :: proc(a: ^Adapter, method: string, params: json.Object, out: ^strings.Builder) -> Rpc_Error {
		switch method {
		case "Application.getInfo":
			write_info(a, out)
		case "Runtime.getState":
			return write_state(a, out)
		case "Scene.getTree":
			return write_tree(a, params, out)
		case "Scene.getNode":
			return write_node_result(a, params, out)
		case "Renderer.getMetrics":
			return write_metrics(a, out)
		}
		return {}
	}

	@(private)
	write_info :: proc(a: ^Adapter, out: ^strings.Builder) {
		strings.write_string(out, `{"protocol":`)
		strings.write_int(out, PROTOCOL_VERSION)
		strings.write_string(out, `,"adapter":{"name":"`)
		strings.write_string(out, ADAPTER_NAME)
		strings.write_string(out, `","version":"`)
		strings.write_string(out, ADAPTER_VERSION)
		strings.write_string(out, `"},"app":{"name":`)
		write_json_string(out, a.app_name)
		strings.write_string(out, `,"version":`)
		write_json_string(out, a.app_version)
		strings.write_string(out, `},"methods":[`)
		first := true
		for name in METHODS {
			if !implemented(a, name) {
				continue
			}
			if !first {
				strings.write_byte(out, ',')
			}
			first = false
			write_json_string(out, name)
		}
		strings.write_string(out, `]}`)
	}

	@(private)
	write_state :: proc(a: ^Adapter, out: ^strings.Builder) -> Rpc_Error {
		data, ok := marshal_any(any{a.state_data, a.state_type}, scratch_allocator(a))
		if !ok || len(data) == 0 {
			return {ERR_APP_FAILED, "the application state could not be encoded"}
		}
		strings.write_string(out, `{"frame":`)
		strings.write_u64(out, a.frame)
		strings.write_string(out, `,"state":`)
		strings.write_string(out, string(data))
		strings.write_byte(out, '}')
		return {}
	}

	@(private)
	write_metrics :: proc(a: ^Adapter, out: ^strings.Builder) -> Rpc_Error {
		last, sum, peak: f64
		n := a.n_intervals
		if n > 0 {
			last = a.intervals[(a.next_slot + METRIC_WINDOW - 1) % METRIC_WINDOW]
			for i in 0 ..< n {
				v := a.intervals[i]
				sum += v
				peak = max(peak, v)
			}
		}
		avg := sum / f64(n) if n > 0 else 0
		fps := 1000.0 / avg if avg > 0 else 0

		mb := Metrics_Builder {
			alloc = scratch_allocator(a),
			sb    = strings.builder_make(scratch_allocator(a)),
		}
		strings.write_byte(&mb.sb, '{')
		if a.metrics != nil {
			a.metrics(&mb)
		}
		if mb.failed {
			return {ERR_APP_FAILED, "an extra metric could not be encoded"}
		}
		strings.write_byte(&mb.sb, '}')
		extra := strings.to_string(mb.sb)
		strings.write_string(out, `{"frame":`)
		strings.write_u64(out, a.frame)
		strings.write_string(out, `,"fps":`)
		write_ms(out, fps)
		strings.write_string(out, `,"frame_time_ms":{"last":`)
		write_ms(out, last)
		strings.write_string(out, `,"avg":`)
		write_ms(out, avg)
		strings.write_string(out, `,"max":`)
		write_ms(out, peak)
		strings.write_string(out, `},"extra":`)
		strings.write_string(out, extra)
		strings.write_byte(out, '}')
		return {}
	}

	@(private)
	positive_int :: proc(v: json.Value) -> (n: int, ok: bool) {
		i, is_int := v.(json.Integer)
		if !is_int || i < 1 || i > 1 << 31 {
			return 0, false
		}
		return int(i), true
	}

	@(private)
	write_tree :: proc(a: ^Adapter, params: json.Object, out: ^strings.Builder) -> Rpc_Error {
		b := builder_make(scratch_allocator(a))
		b.mode = .Tree
		if v, has := params["root"]; has {
			s, is_string := v.(json.String)
			if !is_string {
				return invalid_params("'root' must be a string")
			}
			b.root = s
			b.has_root = true
		}
		if v, has := params["depth"]; has {
			n, ok := positive_int(v)
			if !ok {
				return invalid_params("'depth' must be a positive integer")
			}
			b.depth = n
		}
		if v, has := params["limit"]; has {
			n, ok := positive_int(v)
			if !ok {
				return invalid_params("'limit' must be a positive integer")
			}
			b.limit = n
		}
		if v, has := params["type"]; has {
			s, is_string := v.(json.String)
			if !is_string {
				return invalid_params("'type' must be a string")
			}
			b.type_filter = s
			b.has_type = true
		}
		if v, has := params["label"]; has {
			s, is_string := v.(json.String)
			if !is_string {
				return invalid_params("'label' must be a string")
			}
			b.label_filter = s
			b.has_label = true
		}

		a.scene(&b)

		if b.failed {
			return {ERR_APP_FAILED, "the props of a scene node could not be encoded"}
		}
		if b.has_root && !b.found {
			return {ERR_NODE_NOT_FOUND, strings.concatenate({"no node '", b.root, "'"}, scratch_allocator(a))}
		}
		strings.write_string(out, `{"frame":`)
		strings.write_u64(out, a.frame)
		strings.write_string(out, `,"nodes":[`)
		for &n, i in b.out {
			if i > 0 {
				strings.write_byte(out, ',')
			}
			write_out_node(out, &n)
		}
		strings.write_string(out, `],"truncated":`)
		strings.write_string(out, "true" if b.truncated else "false")
		strings.write_byte(out, '}')
		return {}
	}

	@(private)
	write_node_result :: proc(a: ^Adapter, params: json.Object, out: ^strings.Builder) -> Rpc_Error {
		id, is_string := params["id"].(json.String)
		if !is_string {
			return invalid_params("'id' must be a string")
		}
		b := builder_make(scratch_allocator(a))
		b.mode = .Node
		b.find_id = id

		a.scene(&b)

		if b.failed {
			return {ERR_APP_FAILED, "the props of a scene node could not be encoded"}
		}
		if !b.found || len(b.out) == 0 {
			return {ERR_NODE_NOT_FOUND, strings.concatenate({"no node '", id, "'"}, scratch_allocator(a))}
		}
		strings.write_string(out, `{"frame":`)
		strings.write_u64(out, a.frame)
		strings.write_string(out, `,"node":`)
		write_out_node(out, &b.out[0])
		strings.write_byte(out, '}')
		return {}
	}

} else {

	Metrics_Builder :: struct {}

	// Constants only: they keep the imports used when the adapter is compiled out.
	_ :: runtime.Allocator
	_ :: json.Value
	_ :: reflect.deref
	_ :: strings.Builder
	_ :: utf8.RUNE_ERROR

}
