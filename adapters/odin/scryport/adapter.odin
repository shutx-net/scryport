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

	// Disabled build: nothing but constants, so that no code and no symbol is emitted for the imports.
	_ :: runtime.Allocator
	_ :: c.int
	_ :: virtual.Arena
	_ :: strings.Builder
	_ :: posix.FD
	_ :: time.Tick

}
