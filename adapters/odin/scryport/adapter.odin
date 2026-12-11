package scryport

import "base:runtime"
import "core:c"
import "core:mem/virtual"
import "core:strings"
import "core:sys/posix"
import "core:time"

when SCRYPORT_ADAPTER {

	ENV_SOCKET :: "SCRYPORT_DEBUG_SOCKET"

	// Limits, as in doc/debug-protocol.md.
	MAX_LINE :: 16 * 1024 * 1024 // the longest message accepted from the supervisor
	MAX_WRITE_BACKLOG :: 64 * 1024 * 1024 // unsent bytes after which the connection is given up
	MAX_READ_PER_POLL :: 1024 * 1024 // so a flooding peer cannot hold the frame
	METRIC_WINDOW :: 60

	// Limits of the optional methods, as in doc/phase5.md section 6.
	MAX_FRAME_PIXELS :: 1 << 26 // width * height of a captured frame
	MAX_LOG_QUEUE :: 1000 // entries waiting to be sent
	MAX_LOGS_PER_POLL :: 256 // entries sent by one poll
	LOG_BACKLOG_LIMIT :: 1024 * 1024 // no entry is sent while this much is unsent
	MAX_LOG_MESSAGE :: 65536 // bytes of a message, before the U+2026
	MAX_EVENTS :: 64 // events of one Input.dispatchEvent
	MAX_ECHO :: 256 // bytes of the request's text repeated in an error message

	// Linux: SOCK_CLOEXEC == O_CLOEXEC and SOCK_NONBLOCK == O_NONBLOCK (x86_64 and arm64).
	when ODIN_OS == .Linux {
		SOCK_CLOEXEC :: posix.O_CLOEXEC
		SOCK_NONBLOCK :: posix.O_NONBLOCK
		HAVE_SOCK_FLAGS :: true
	} else {
		HAVE_SOCK_FLAGS :: false
	}

	// A waitFrames request that is waiting for its frame.
	Pending_Wait :: struct {
		due: u64, // answered in the poll whose frame is `due`
		id:  string, // the request id as JSON text
	}

	// A log entry waiting for the supervisor.
	Log_Entry :: struct {
		level:   Log_Level,
		frame:   u64, // the poll count when `log` was called
		dropped: u64, // entries dropped before this one was queued
		message: string, // owned by the persistent allocator, already cut
	}

	// Everything the adapter owns. All state hangs off this struct, so tests can run many adapters
	// without a socket. `global` is the instance behind the public procedures.
	Adapter :: struct {
		active:       bool, // false: inert (never connected, disconnected, shut down)
		fd:           posix.FD, // -1 in tests: no socket, bytes are fed and collected by hand
		frame:        u64, // the number of polls
		app_name:     string,
		app_version:  string,
		has_state:    bool,
		state_data:   rawptr, // the pointee of Config.state ...
		state_type:   typeid, // ... and its type
		scene:        Scene_Proc,
		metrics:      Metrics_Proc,
		rbuf:         [dynamic]byte, // received bytes; [rstart:] is unconsumed
		rstart:       int,
		wbuf:         [dynamic]byte, // bytes not yet sent; [wpos:] is unsent
		wpos:         int,
		pending:      [dynamic]Pending_Wait,
		intervals:    [METRIC_WINDOW]f64, // ms between consecutive polls (a ring)
		n_intervals:  int,
		next_slot:    int,
		last_tick:    time.Tick,
		have_tick:    bool,
		scratch:      virtual.Arena, // per-poll memory, reset at the end of every poll
		scratch_live: bool,
		capture:      Capture_Proc,
		dispatch:     Dispatch_Proc,
		log_on:       bool, // Config.log
		logq:         [dynamic]Log_Entry, // [log_head:] is unsent
		log_head:     int,
		log_dropped:  u64, // entries dropped since the last one that was queued
		subscribed:   bool, // Log.subscribe was answered on this connection
	}

	global: Adapter = {
		fd = -1,
	}

	// Long-lived memory of the adapter. Never the application's context.allocator.
	@(private)
	persistent :: proc() -> runtime.Allocator {
		return runtime.heap_allocator()
	}

	@(private)
	scratch_allocator :: proc(a: ^Adapter) -> runtime.Allocator {
		return virtual.arena_allocator(&a.scratch)
	}

	// Connects once, if SCRYPORT_DEBUG_SOCKET names a socket. Any failure leaves the adapter inert.
	@(private)
	adapter_init :: proc(a: ^Adapter, cfg: Config) {
		adapter_close(a)
		fd, ok := connect_from_env()
		if !ok {
			return
		}
		if !adapter_setup(a, cfg, fd) {
			posix.close(fd)
		}
	}

	// Sets up an active adapter on `fd` (-1: no socket). False when memory for it is not available.
	@(private)
	adapter_setup :: proc(a: ^Adapter, cfg: Config, fd: posix.FD) -> bool {
		pa := persistent()
		a^ = {
			fd = -1,
		}
		if virtual.arena_init_growing(&a.scratch) != nil {
			return false
		}
		a.scratch_live = true
		a.fd = fd
		a.app_name = strings.clone(cfg.app_name, pa)
		a.app_version = strings.clone(cfg.app_version, pa)
		// `cfg.state` is an `any` whose data points at a temporary copy of the pointer, so take the
		// pointer itself now.
		if cfg.state != nil {
			info := runtime.type_info_base(type_info_of(cfg.state.id))
			if pointer, is_pointer := info.variant.(runtime.Type_Info_Pointer); is_pointer {
				a.state_data = (^rawptr)(cfg.state.data)^
				a.state_type = pointer.elem.id
				a.has_state = a.state_data != nil
			}
		}
		a.scene = cfg.scene
		a.metrics = cfg.metrics
		a.capture = cfg.capture
		a.dispatch = cfg.dispatch
		a.log_on = cfg.log
		a.logq = make([dynamic]Log_Entry, 0, 16, pa)
		a.rbuf = make([dynamic]byte, 0, 4096, pa)
		a.wbuf = make([dynamic]byte, 0, 4096, pa)
		a.pending = make([dynamic]Pending_Wait, 0, 8, pa)
		a.active = true
		return true
	}

	// Closes the connection and frees what the adapter holds. Safe to call at any time, repeatedly.
	@(private)
	adapter_close :: proc(a: ^Adapter) {
		connection_lost(a)
		if a.scratch_live {
			virtual.arena_destroy(&a.scratch)
			a.scratch_live = false
		}
	}

	// The adapter becomes inert: close the socket, drop buffers and waiting requests. The scratch
	// arena is kept until the end of the current poll (responses may still be being built).
	@(private)
	connection_lost :: proc(a: ^Adapter) {
		pa := persistent()
		if a.fd != -1 {
			posix.close(a.fd)
			a.fd = -1
		}
		a.active = false
		for p in a.pending {
			delete(p.id, pa)
		}
		delete(a.pending)
		for i in a.log_head ..< len(a.logq) {
			delete(a.logq[i].message, pa)
		}
		delete(a.logq)
		a.logq = nil
		a.log_head = 0
		a.log_dropped = 0
		a.subscribed = false
		delete(a.rbuf)
		delete(a.wbuf)
		a.pending = nil
		a.rbuf = nil
		a.wbuf = nil
		a.rstart = 0
		a.wpos = 0
		if len(a.app_name) > 0 {
			delete(a.app_name, pa)
			a.app_name = ""
		}
		if len(a.app_version) > 0 {
			delete(a.app_version, pa)
			a.app_version = ""
		}
	}

	@(private)
	adapter_poll :: proc(a: ^Adapter) {
		if !a.active {
			return
		}
		now := time.tick_now()
		interval := 0.0
		has_interval := false
		if a.have_tick {
			interval = time.duration_milliseconds(time.tick_diff(a.last_tick, now))
			has_interval = true
		}
		a.last_tick = now
		a.have_tick = true

		if a.fd != -1 {
			read_socket(a)
		}
		poll_core(a, interval, has_interval)
		if a.fd != -1 {
			flush_socket(a)
		}
		if !a.active && a.scratch_live {
			virtual.arena_destroy(&a.scratch)
			a.scratch_live = false
		}
	}

	// One frame of work without any I/O: count the frame, handle the received lines, answer the
	// waitFrames requests that are due. `interval_ms` is the time since the previous poll.
	@(private)
	poll_core :: proc(a: ^Adapter, interval_ms: f64, has_interval: bool) {
		if !a.active {
			return
		}
		a.frame += 1
		if has_interval {
			a.intervals[a.next_slot] = interval_ms
			a.next_slot = (a.next_slot + 1) % METRIC_WINDOW
			a.n_intervals = min(a.n_intervals + 1, METRIC_WINDOW)
		}
		process_input(a)
		if a.active {
			answer_due(a)
		}
		if a.active {
			emit_logs(a)
		}
		virtual.arena_free_all(&a.scratch)
		if !a.active && a.scratch_live {
			virtual.arena_destroy(&a.scratch)
			a.scratch_live = false
		}
	}

	// Splits the received bytes into lines and handles each one.
	@(private)
	process_input :: proc(a: ^Adapter) {
		for a.active {
			pending_bytes := string(a.rbuf[a.rstart:])
			i := strings.index_byte(pending_bytes, '\n')
			if i < 0 {
				break
			}
			line := a.rbuf[a.rstart:a.rstart + i]
			a.rstart += i + 1
			if len(line) > MAX_LINE {
				connection_lost(a)
				return
			}
			if len(line) > 0 {
				handle_line(a, line)
			}
		}
		if !a.active {
			return
		}
		if a.rstart == len(a.rbuf) {
			clear(&a.rbuf)
			a.rstart = 0
		} else if a.rstart > 0 {
			remove_range(&a.rbuf, 0, a.rstart)
			a.rstart = 0
		}
		if len(a.rbuf) > MAX_LINE {
			connection_lost(a) // an unterminated line over the cap
		}
	}

	@(private)
	answer_due :: proc(a: ^Adapter) {
		pa := persistent()
		alloc := scratch_allocator(a)
		due := make([dynamic]Pending_Wait, 0, 4, alloc)
		kept := 0
		for i in 0 ..< len(a.pending) {
			p := a.pending[i]
			if p.due > a.frame {
				a.pending[kept] = p
				kept += 1
			} else {
				append(&due, p)
			}
		}
		resize(&a.pending, kept)
		for p in due {
			if a.active {
				sb := strings.builder_make(alloc)
				strings.write_string(&sb, `{"frame":`)
				strings.write_u64(&sb, a.frame)
				strings.write_byte(&sb, '}')
				send_result(a, p.id, strings.to_string(sb))
			}
			delete(p.id, pa)
		}
	}

	// Appends one message (and its line feed) to the bytes waiting to be sent. A message whose line
	// (line feed included) would be over MAX_LINE is dropped, never sent: the supervisor ends the
	// connection on such a line. `send_result` turns an over-long result into an error before this;
	// only an error that is itself too long (a request id of nearly 16 MiB) is dropped here.
	@(private)
	queue_line :: proc(a: ^Adapter, message: string) {
		if !a.active || len(message) + 1 > MAX_LINE {
			return
		}
		append(&a.wbuf, message)
		append(&a.wbuf, '\n')
		if len(a.wbuf) - a.wpos > MAX_WRITE_BACKLOG {
			connection_lost(a)
		}
	}

	// ---- log (doc/phase5.md section 6.4) ---------------------------------------------------------

	// Queues one entry (see `log`). The message is copied with the persistent allocator.
	@(private)
	adapter_log :: proc(a: ^Adapter, level: Log_Level, message: string) {
		if !a.active || !a.log_on {
			return
		}
		if len(a.logq) - a.log_head >= MAX_LOG_QUEUE {
			a.log_dropped += 1
			return
		}
		keep := len(message)
		cut := false
		if keep > MAX_LOG_MESSAGE {
			// Back up to the start of a UTF-8 sequence (at most 3 bytes, the longest tail of a valid
			// sequence), so the cut keeps whole characters and invalid input is not erased.
			keep = MAX_LOG_MESSAGE
			for back := 0; back < 3 && message[keep] & 0xC0 == 0x80; back += 1 {
				keep -= 1
			}
			cut = true
		}
		pa := persistent()
		text, err := make([]byte, keep + 3 if cut else keep, pa)
		if err != nil {
			a.log_dropped += 1
			return
		}
		copy(text, message[:keep])
		if cut {
			copy(text[keep:], "…")
		}
		entry := Log_Entry {
			level   = level if level >= .Debug && level <= .Error else .Info,
			frame   = a.frame,
			dropped = a.log_dropped,
			message = string(text),
		}
		if _, append_err := append(&a.logq, entry); append_err != nil {
			delete(text, pa)
			a.log_dropped += 1
			return
		}
		a.log_dropped = 0
	}

	LOG_LEVELS := [Log_Level]string {
		.Debug = "debug",
		.Info  = "info",
		.Warn  = "warn",
		.Error = "error",
	}

	// Sends queued entries, oldest first: at most MAX_LOGS_PER_POLL, and none while LOG_BACKLOG_LIMIT bytes
	// or more are unsent, so the entries cannot fill the backlog that ends the connection. The check is
	// made before every entry, because one entry can be much larger than its message (escapes).
	@(private)
	emit_logs :: proc(a: ^Adapter) {
		if !a.subscribed || a.log_head >= len(a.logq) {
			return
		}
		pa := persistent()
		sb := strings.builder_make(pa)
		defer strings.builder_destroy(&sb)
		for sent := 0; sent < MAX_LOGS_PER_POLL && a.log_head < len(a.logq) && a.active; sent += 1 {
			if len(a.wbuf) - a.wpos >= LOG_BACKLOG_LIMIT {
				break
			}
			e := a.logq[a.log_head]
			strings.builder_reset(&sb)
			strings.write_string(&sb, `{"jsonrpc":"2.0","method":"Log.entryAdded","params":{"frame":`)
			strings.write_u64(&sb, e.frame)
			strings.write_string(&sb, `,"level":"`)
			strings.write_string(&sb, LOG_LEVELS[e.level])
			strings.write_string(&sb, `","message":`)
			write_json_string(&sb, e.message)
			if e.dropped > 0 {
				strings.write_string(&sb, `,"dropped":`)
				strings.write_u64(&sb, e.dropped)
			}
			strings.write_string(&sb, `}}`)
			delete(e.message, pa)
			a.log_head += 1
			queue_line(a, strings.to_string(sb)) // may end the connection, which frees the queue
		}
		if !a.active {
			return
		}
		if a.log_head == len(a.logq) {
			clear(&a.logq)
			a.log_head = 0
		} else if a.log_head >= 256 && a.log_head * 2 > len(a.logq) {
			remove_range(&a.logq, 0, a.log_head)
			a.log_head = 0
		}
	}

	// ---- Renderer.captureFrame (doc/phase5.md section 6.3) ---------------------------------------

	MSG_FRAME_FAILED :: "the application failed to produce a frame"
	MSG_FRAME_TOO_LARGE :: "the frame is too large"
	MSG_FRAME_INVALID :: "the frame size is invalid"

	Frame_State :: enum {
		None, // `frame_rgba` was not called yet
		Ok,
		Failed,
	}

	// The state of one `Renderer.captureFrame` request; the application receives a pointer to it.
	Frame_Builder :: struct {
		path:    cstring,
		alloc:   runtime.Allocator, // the poll's scratch arena
		live:    bool, // inside the capture callback
		state:   Frame_State,
		created: bool, // the file exists and goes away when the request fails
		width:   i32,
		height:  i32,
		error:   string, // the message of the failure, when `state` is .Failed
	}

	// Records the first failure and removes the file, if one was created.
	@(private)
	frame_fail :: proc(f: ^Frame_Builder, text: string) {
		if f.state != .Failed {
			f.error = text
		}
		f.state = .Failed
		if f.created {
			posix.unlink(f.path)
			f.created = false
		}
	}

	@(private)
	frame_write_failed :: proc(f: ^Frame_Builder, err: posix.Errno) {
		frame_fail(f, strings.concatenate({"the frame could not be written: ", string(posix.strerror(err))}, f.alloc))
	}

	// Writes all of `p`, retrying after EINTR and short writes.
	@(private)
	write_all :: proc(fd: posix.FD, p: []byte) -> posix.Errno {
		rest := p
		for len(rest) > 0 {
			w := posix.write(fd, raw_data(rest), c.size_t(len(rest)))
			if w < 0 {
				err := posix.errno()
				if err == .EINTR {
					continue
				}
				return err
			}
			if w == 0 {
				return .EIO
			}
			rest = rest[w:]
		}
		return .NONE
	}

	// `frame_rgba`: checks the arguments, creates the file (never over an existing file or symlink,
	// mode 0600, close-on-exec) and writes the rows.
	@(private)
	builder_frame_rgba :: proc(f: ^Frame_Builder, width, height: i32, pixels: []u8, stride: int) -> bool {
		if f == nil || !f.live {
			return false
		}
		if f.state != .None {
			frame_fail(f, MSG_FRAME_FAILED) // a second call fails the request
			return false
		}
		if raw_data(pixels) == nil {
			frame_fail(f, MSG_FRAME_FAILED)
			return false
		}
		if width < 1 || height < 1 {
			frame_fail(f, MSG_FRAME_INVALID)
			return false
		}
		if i64(width) * i64(height) > MAX_FRAME_PIXELS {
			frame_fail(f, MSG_FRAME_TOO_LARGE)
			return false
		}
		row_bytes := int(width) * 4
		row_stride := stride if stride != 0 else row_bytes
		rows := int(height)
		// The last row needs only `row_bytes`; the division keeps the product from overflowing.
		if row_stride < row_bytes || (rows > 1 && row_stride > len(pixels) / (rows - 1)) {
			frame_fail(f, MSG_FRAME_INVALID)
			return false
		}
		if (rows - 1) * row_stride + row_bytes > len(pixels) {
			frame_fail(f, MSG_FRAME_INVALID)
			return false
		}
		fd := posix.open(f.path, {.WRONLY, .CREAT, .EXCL, .NOFOLLOW, .CLOEXEC}, posix.mode_t{.IRUSR, .IWUSR})
		if fd == -1 {
			frame_write_failed(f, posix.errno())
			return false
		}
		f.created = true
		err: posix.Errno
		if row_stride == row_bytes {
			err = write_all(fd, pixels[:row_bytes * rows]) // no padding between the rows: one write
		} else {
			for y in 0 ..< rows {
				err = write_all(fd, pixels[y * row_stride:][:row_bytes])
				if err != .NONE {
					break
				}
			}
		}
		if posix.close(fd) != .OK && err == .NONE {
			if close_err := posix.errno(); close_err != .EINTR {
				err = close_err
			}
		}
		if err != .NONE {
			frame_write_failed(f, err)
			return false
		}
		f.width = width
		f.height = height
		f.state = .Ok
		return true
	}

	// ---- socket ----------------------------------------------------------------------------------

	// One non-blocking, close-on-exec attempt to connect to $SCRYPORT_DEBUG_SOCKET. A non-blocking
	// AF_UNIX connect either completes at once or fails (ENOENT, EAGAIN, ...), so it never blocks.
	@(private)
	connect_from_env :: proc() -> (fd: posix.FD, ok: bool) {
		env := posix.getenv(ENV_SOCKET)
		if env == nil || len(env) == 0 {
			return -1, false
		}
		path := string(env)
		addr: posix.sockaddr_un
		if len(path) >= len(addr.sun_path) {
			return -1, false
		}
		addr.sun_family = .UNIX
		for i in 0 ..< len(path) {
			addr.sun_path[i] = c.char(path[i])
		}

		fd = -1
		when HAVE_SOCK_FLAGS {
			fd = posix.socket(.UNIX, posix.Sock(c.int(posix.SOCK_STREAM) | SOCK_CLOEXEC | SOCK_NONBLOCK))
		} else {
			fd = posix.socket(.UNIX, .STREAM)
			if fd != -1 {
				flags := posix.fcntl(fd, .GETFL)
				if posix.fcntl(fd, .SETFD, posix.FD_CLOEXEC) == -1 ||
				   flags == -1 ||
				   posix.fcntl(fd, .SETFL, flags | c.int(posix.O_NONBLOCK)) == -1 {
					posix.close(fd)
					fd = -1
				}
			}
		}
		if fd == -1 {
			return -1, false
		}
		if posix.connect(fd, (^posix.sockaddr)(&addr), size_of(addr)) != .OK {
			posix.close(fd)
			return -1, false
		}
		return fd, true
	}

	// Reads what the socket has (at most MAX_READ_PER_POLL). EOF and errors end the connection.
	@(private)
	read_socket :: proc(a: ^Adapter) {
		chunk: [64 * 1024]byte
		total := 0
		for total < MAX_READ_PER_POLL {
			r := posix.recv(a.fd, raw_data(chunk[:]), c.size_t(len(chunk)), {})
			if r > 0 {
				total += int(r)
				append(&a.rbuf, ..chunk[:r])
				continue
			}
			if r == 0 {
				connection_lost(a) // end of file
				return
			}
			#partial switch posix.errno() {
			case .EINTR:
				continue
			case .EAGAIN:
				return // nothing more to read now
			case:
				connection_lost(a)
				return
			}
		}
	}

	// Sends as much of the write buffer as the socket takes; the rest waits for the next poll.
	@(private)
	flush_socket :: proc(a: ^Adapter) {
		for a.active && a.wpos < len(a.wbuf) {
			left := a.wbuf[a.wpos:]
			r := posix.send(a.fd, raw_data(left), c.size_t(len(left)), {.NOSIGNAL})
			if r > 0 {
				a.wpos += int(r)
				continue
			}
			if r == 0 {
				break
			}
			#partial switch posix.errno() {
			case .EINTR:
				continue
			case .EAGAIN:
				break
			case:
				connection_lost(a)
				return
			}
			break
		}
		if !a.active {
			return
		}
		if a.wpos == len(a.wbuf) {
			clear(&a.wbuf)
			a.wpos = 0
		} else if a.wpos > 1024 * 1024 && a.wpos * 2 > len(a.wbuf) {
			remove_range(&a.wbuf, 0, a.wpos)
			a.wpos = 0
		}
	}

} else {

	// Disabled build: the type stays so that `Capture_Proc` can be declared.
	Frame_Builder :: struct {}

	// Disabled build: nothing but constants, so that no code and no symbol is emitted for the imports.
	_ :: runtime.Allocator
	_ :: c.int
	_ :: virtual.Arena
	_ :: strings.Builder
	_ :: posix.FD
	_ :: time.Tick

}
