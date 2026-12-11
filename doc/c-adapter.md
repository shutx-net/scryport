# Embedding the scryport Debug Adapter in a C or C++ application

This guide is for C and C++ developers (and for developers of languages that can call C functions) who want `scryport inspect` and `scryport wait frames` to work with their application. The adapter is the header `adapters/c/scryport.h` and the source `adapters/c/scryport.c` of this repository. It speaks the [Debug Protocol](./debug-protocol.md) (version 1) and implements its six methods under the same rules as the [Odin adapter](./odin-adapter.md); only the way you describe state and scene differs, because C has no reflection. Three more methods are optional and you switch them on in the config: the frame the application rendered (section 3.5), input events (section 3.6) and the application's log (section 3.7). Agents that use the result should read [agent-guide.md](./agent-guide.md). The design is in [phase4.md](./phase4.md) (section 6) and, for the optional methods, [phase5.md](./phase5.md) (sections 6 and 8).

The adapter is optional and inert outside scryport: it does nothing unless the application was started by `scryport launch`. It has no threads and needs only libc. The application calls `scryport_poll()` once per frame, and everything (reading requests, running your callbacks, writing answers) happens inside that call.

The running example is `fixtures/c-adapter/app.c`, a C + Xlib program with four coloured boxes. Section 5 has a complete small program without a window toolkit.

The samples below come from real runs on this repository (`scryport` built from it and the programs of the guide compiled with the commands shown). `...` marks a part left out. Process ids, display numbers, session paths, times, frame numbers and the `fps` and `frame_time_ms` values differ from run to run, and the programs were built in a scratch directory, so their compile commands are shown with shortened paths.

## 1. Getting the files

There is nothing to install. Choose one of three ways.

**Drop the two files into your project.** Copy `scryport.h` and `scryport.c` (from `adapters/c`) into your tree, add `scryport.c` to your build, and put the header's directory on the include path. The program of section 5, built with the warnings the adapter itself is built with:

```
$ cc -std=c11 -Wall -Wextra -Wpedantic -Werror -O1 -g -Iadapters/c counter.c adapters/c/scryport.c -o counter
```

The C fixture needs Xlib as well (its own dependency, not the adapter's):

```
$ cc -std=c11 -Wall -Wextra -Wpedantic -Werror -O1 -g -Iadapters/c fixtures/c-adapter/app.c adapters/c/scryport.c -lX11 -o c-fixture
```

`scryport.c` is plain C11 plus POSIX.1-2008 (it defines `_POSIX_C_SOURCE 200809L` itself) and needs no library beyond libc and no extra flag. It compiles without warnings under `-std=c11 -Wall -Wextra -Wpedantic -Werror` at every optimisation level, and it is checked under AddressSanitizer and UndefinedBehaviorSanitizer. Your own code, built with strict `-std=c11`, needs `#define _POSIX_C_SOURCE 200809L` before its includes only if it calls POSIX functions such as `nanosleep` (the examples do).

**Build the static library with make.**

```
$ make -C adapters/c
$ make -C adapters/c check
...
build/scryport_test
scryport_test: skipping the locale assertions: no locale with a decimal comma is installed
scryport_test: skipping the locale assertions: no locale with a decimal comma is installed
scryport_test: 48 tests passed (3225 checks)
build/scryport_off_test
scryport_off_test: ok (8 checks)
build/scryport_cxx_test
scryport_cxx_test: ok (scryport-c 0.1.0)
make check: ok
$ make -C adapters/c install PREFIX=/usr/local
```

`make` writes `adapters/c/build/libscryport.a` (compiled with `-fPIC`, so it can also go into a shared object). `make check` runs the C unit tests, a C++17 program that includes the header and links the library, and a check of the compiled-out build (section 6); the skipped locale assertions run where a decimal-comma locale is installed (the Nix build has one). `make install` copies `lib/libscryport.a` and `include/scryport.h` under `PREFIX` (default `/usr/local`). Linking the library:

```
$ cc -std=c11 -O1 -I/path/to/include counter.c /path/to/lib/libscryport.a -o counter
```

Put the library after the objects that use it.

**Build it with Nix.**

```
$ nix build .#c-adapter -L
$ ls result/lib/libscryport.a result/include/scryport.h
result/include/scryport.h
result/lib/libscryport.a
```

The build runs `make check` in the Nix sandbox (`nix flake check` runs it as `checks.c-adapter`), and the package holds the library and the header only.

The adapter reports itself as name `scryport-c`, version `0.1.0` (`SCRYPORT_C_ADAPTER_NAME` and `SCRYPORT_C_ADAPTER_VERSION` in the header).

## 2. Where the three calls go

```c
int main(void) {
    app a = {0};
    /* ... create the window and set up the state ... */

    scryport_config config = {0};
    config.app_name = "my-app";
    config.app_version = "0.1.0";
    config.state = write_state;
    config.scene = write_scene;
    config.user = &a;
    scryport_init(&config);

    for (;;) {
        /* handle events, update, draw and present the frame */
        scryport_poll(); /* once per frame, after the frame was presented */
    }
    scryport_shutdown(); /* at exit, if your loop can end */
}
```

- `scryport_init(&config)` once, after the application is set up (the window exists, the state is initialised), from the thread that will call `scryport_poll`. It connects to the supervisor, once. If that fails, or `SCRYPORT_DEBUG_SOCKET` is not set or is empty, the adapter stays inert and every later call does nothing. There is no retry and no reconnection. The strings in the config are copied, and `config` itself need not outlive the call (a NULL pointer is the same as an all-zero config: the adapter then connects but offers no state and no scene). A second call closes the first connection and starts over.
- `scryport_poll()` exactly once per frame, right after the frame was presented (after the buffer swap or `XFlush`/`glXSwapBuffers`). Then the state and scene you report are the ones the user sees, and `wait frames` counts displayed frames. Calling it twice per frame or skipping it makes the frame counter count polls, not frames. `poll` never blocks: sockets are non-blocking and what cannot be written now is sent by the next call. It reads at most 1 MiB per call.
- `scryport_shutdown()` once at exit. It closes the socket and frees the adapter's memory. `poll` does nothing afterwards. It is safe to call before `init`, twice, or when the adapter is inert. A program that is ended by a signal (as scryport ends the application when you `stop`) need not call it.

The first `poll` answers the supervisor's handshake. Until then `scryport status` shows the adapter as `waiting`, so an application that is slow to reach its first frame is not an error: the agent runs `scryport wait adapter`. The `init`, `poll` and `shutdown` calls are ignored when made from inside one of your callbacks.

The fixture's loop (Xlib, abridged) shows the placement: events are drained, the frame is drawn and flushed, then `scryport_poll()`, then a 16 ms sleep.

```c
for (;;) {
    int dirty = 0;
    while (XPending(a.display) > 0) { /* XNextEvent, handle ... */ }
    if (dirty) draw(&a);
    XFlush(a.display);
    scryport_poll();
    struct timespec pause = {0, 16 * 1000 * 1000};
    nanosleep(&pause, NULL);
}
```

## 3. The `scryport_config`

```c
typedef struct scryport_config {
    const char *app_name;        /* NULL is "" */
    const char *app_version;     /* NULL is "" */
    scryport_state_fn state;     /* NULL: Runtime.getState is not offered */
    scryport_scene_fn scene;     /* NULL: Scene.getTree and Scene.getNode are not offered */
    scryport_metrics_fn metrics; /* NULL: extra is {} */
    void *user;                  /* passed to every callback */
    scryport_capture_fn capture;   /* NULL: Renderer.captureFrame is not offered */
    scryport_dispatch_fn dispatch; /* NULL: Input.dispatchEvent is not offered */
    int log;                       /* nonzero: Log.subscribe is offered and scryport_log() forwards */
} scryport_config;
```

Everything except the names is optional. A method is offered (listed in `methods` and answered) only when you gave what it needs. Initialise the struct with `= {0}` and set the fields you use. The last three fields were added with the optional methods, at the end of the struct: a zero-initialised config from before them offers exactly the six methods, and nothing else has to change in your code. The struct grew, so an object file compiled with an older `scryport.h` must not be linked with a newer `scryport.c` or `libscryport.a`: rebuild everything that includes the header (take both from the same checkout).

| Method | Offered when |
| --- | --- |
| `Application.getInfo` | always |
| `Renderer.getMetrics` | always (`fps` and `frame_time_ms` come from the intervals between `poll` calls) |
| `Renderer.waitFrames` | always |
| `Runtime.getState` | `state` is set |
| `Scene.getTree`, `Scene.getNode` | `scene` is set |
| `Renderer.captureFrame` | `capture` is set |
| `Input.dispatchEvent` | `dispatch` is set |
| `Log.subscribe` | `log` is nonzero |

`app_name` and `app_version` appear in `status` as `app`. All callbacks are called inside `scryport_poll()`, on the thread that called it, with your `user` pointer. They run at a frame boundary, so they see a consistent application and need no locking.

### 3.1 State and the JSON writer

C has no reflection, so you write the state as JSON with the adapter's writer. The `state` callback receives a writer `out` and must write exactly one JSON object into it, and return 0:

```c
static int write_state(scryport_json *out, void *user) {
    const app *a = user;
    scryport_json_object_begin(out);
    scryport_json_key(out, "frame_count");
    scryport_json_int(out, a->frame_count);
    scryport_json_key(out, "last_action");
    scryport_json_string(out, a->last_action); /* NULL is written as null */
    scryport_json_object_end(out);
    return 0;
}
```

`scryport inspect state` prints it under `state`; `--pointer /frame_count` picks one value.

The writer functions are `scryport_json_object_begin/_end`, `array_begin/_end`, `key`, `string`, `int` (`int64_t`), `uint` (`uint64_t`), `double`, `bool`, `null` and `raw`. Inside an object a `key` comes first and every value needs one; inside an array values follow each other. Strings are NUL-terminated UTF-8; invalid UTF-8 is written as U+FFFD. Strings are escaped as JSON requires. A `double` is written with 17 significant digits (it round-trips) and always with `.` as the decimal separator, whatever `LC_NUMERIC` says. `scryport_json_raw(out, json, length)` embeds one complete JSON value you already have (from a JSON library, for example); it is validated first, and white space outside strings is dropped so the message stays one line.

The writer is owned by the adapter and valid only inside the callback it was given to (the props writer of section 3.2 until the next scene call). Every `scryport_json_*` function does nothing when given NULL.

**Writer errors.** Misuse puts the writer into a failed state, later calls do nothing, and the request fails (JSON-RPC `-32000`, CLI: `adapter_error`) while the application keeps running. These are errors:

- a key outside an object, a value without a key, two keys in a row, a mismatched `end`, a second top-level value;
- a `double` that is NaN or infinite;
- `scryport_json_raw` with text that is not valid JSON or not valid UTF-8, or whose number does not fit a double: a number whose magnitude is above the largest double (about 1.8e308, so `1e400` or an integer of 400 digits) is rejected, because the supervisor would refuse the whole line and close the adapter for good. A number that is too small (`1e-400`) is accepted and written as it is;
- nesting deeper than 64 levels (raw values count too);
- a container still open when the callback returns, or a callback that wrote anything but one object (state, props) or anything but key/value pairs (metrics `extra`);
- a callback that returns non-zero.

The failed request answers with a message: "the application state could not be encoded" for a writer error, "the application failed to produce its state" when the callback returned non-zero. For props: "the props of a scene node could not be encoded"; for metrics: "an extra metric could not be encoded" and "the application failed to produce its metrics". Real runs, with variants of the program of section 5, and the CLI's view. The first variant writes a `double` that is infinity, the second returns 1 from the callback (two `key` calls in a row give the same message as the first):

```
$ scryport inspect state
{"ok":false,"error":{"code":"adapter_error","message":"the Debug Adapter returned an error: the application state could not be encoded","details":{"code":-32000,"message":"the application state could not be encoded"}}}
[exit=1]
$ scryport inspect state
{"ok":false,"error":{"code":"adapter_error","message":"the Debug Adapter returned an error: the application failed to produce its state","details":{"code":-32000,"message":"the application failed to produce its state"}}}
[exit=1]
```

A raw value that is valid is embedded (a state of `{"frame_count": <raw>, ...}` with the raw text `{"items": [1, 2.5e3, "x"], "ratio": 0.25}`; the CLI prints numbers its own way, hence `2500.0`), and one with `1e400` fails like the first sample:

```
$ scryport inspect state
{"ok":true,"frame":2,"state":{"frame_count":{"items":[1,2500.0,"x"],"ratio":0.25},"last_action":null}}
```

`scryport_json_raw` validates by first building a temporary tree of the whole value, which costs a few dozen bytes per JSON token while it runs. That is fine for application state; do not use it for values of many megabytes.

### 3.2 Scene

`scene` is called once per `Scene.getTree` or `Scene.getNode` request, inside `poll`. It describes the scene by calling `scryport_node` for each node, in pre-order (a parent before its children). The request's filters (`root`, `depth`, `limit`, `type`, `label`) are applied by the adapter, not by you; nodes that do not match are never encoded. So you can describe the whole scene every time and let the adapter pick.

```c
static void write_scene(scryport_scene *scene, void *user) {
    const app *a = user;
    for (int i = 0; i < 3; i++) {
        const button *b = &a->buttons[i];
        int more = scryport_node(scene, b->id, "button", b->label, 1, &b->rect, 0);
        scryport_json *props = scryport_node_props(scene); /* NULL: not part of the answer */
        if (props != NULL) {
            scryport_json_object_begin(props);
            scryport_json_key(props, "pushed");
            scryport_json_bool(props, b->pushed);
            scryport_json_object_end(props);
        }
        if (more == 0) {
            return;
        }
    }
}
```

The signature:

```c
int scryport_node(scryport_scene *scene, const char *id, const char *type, const char *label,
                  int visible, const scryport_rect *bounds, int children);
scryport_json *scryport_node_props(scryport_scene *scene);
```

- `id`: unique in the scene, and stable across frames for as long as the object exists (agents pass it to `inspect node`). `type`: the node kind, matched exactly by `--type`. Neither may be NULL. `label`: a human-readable name, matched as a substring by `--label`, or NULL for none (such a node never matches a label filter).
- `visible`: nonzero when the node was drawn in this frame.
- `bounds`: the bounding rectangle drawn in this frame, `scryport_rect {x, y, width, height}` in pixels (`int32_t`), origin at the top-left corner of the **window**, not the screen. scryport adds the window position and reports `screen_bounds`. Pass NULL for nodes with no position or that are off screen: agents cannot click such nodes.
- `children`: the number of direct children if you know it cheaply, else -1 (so that `child_count` can be reported for nodes cut off by `--depth` without walking them). Pass 0 for a node with no children.
- The strings and `bounds` are copied during the call, so temporary buffers are fine.
- Return value: 0 means the request has been answered completely (the limit was reached, or the node asked for was found), so you may stop walking your scene. Returning early is an optimisation; continuing is always correct and the adapter ignores further calls.
- `scryport_node_props`: returns the writer for the props of the node emitted last, or NULL when that node is not part of the result (filtered out, too deep, over the limit, not the node asked for). A NULL tells you not to compute props at all. Otherwise write exactly one JSON object into it. Not calling it, or taking the writer and writing nothing, gives a node without `props`. Call it right after `scryport_node`, even when that returned 0 (the node asked for by `Scene.getNode` is the one that returns 0). The writer is valid until the next `scryport_node`, `scryport_begin_children` or `scryport_end_children` call.

A `scryport_node` call with the same arguments on a request that does not need that node costs almost nothing; `props` is encoded only for nodes that are returned.

Sizes. A response can be at most 16 MiB. A longer response is not sent: the request gets the error `-32000` with the message "result exceeds the 16 MiB message limit" (CLI: `adapter_error`), and the connection stays open. Lower `--limit` or shrink `props`.

### 3.3 Nesting and `scryport_skip_children`

For a tree, emit a node, then its children between `scryport_begin_children` and `scryport_end_children`. The nodes emitted until the matching `end_children` are the children of the node emitted last (their `parent` is its `id`). `scryport_skip_children` returns nonzero when the request needs nothing from the descendants of the node emitted last (they are too deep, or outside the requested root), so you can avoid walking a big subtree. The fixture's scene is a panel with four boxes (abridged):

```c
scryport_rect panel = {0, 0, WIDTH, HEIGHT};
if (scryport_node(scene, "panel", "panel", "panel", 1, &panel, BOX_COUNT) == 0 ||
    scryport_skip_children(scene)) {
    return;
}
scryport_begin_children(scene);
for (int i = 0; i < BOX_COUNT; i++) {
    /* scryport_node for box-i, then its props */
}
scryport_end_children(scene);
```

Always match every `begin_children` with an `end_children`, and call them right after the `node` they belong to. Calling `skip_children` is never required for correctness. (Here a node whose children were cut off by `--depth` shows `child_count`: `inspect tree --depth 1` returns the panel with `"child_count":4`.)

### 3.4 Metrics

`Renderer.getMetrics` reports `fps` and `frame_time_ms` on its own (`last`, `avg`, `max` over the most recent 60 frames, from a monotonic clock; both are 0 until two polls have happened; the numbers are written with two decimals). Set `metrics` to add application-defined numbers to the `extra` object. The callback receives the writer with the `extra` object already open: write key/value pairs and do not close it.

```c
static int write_metrics(scryport_json *extra, void *user) {
    (void)user;
    scryport_json_key(extra, "buttons");
    scryport_json_int(extra, 3);
    return 0;
}
```

Without a `metrics` callback `extra` is `{}`.

### 3.5 The frame: `capture` and `scryport_frame_rgba`

`scryport inspect frame` saves the frame the application itself rendered as a PNG. Set `config.capture` to a function that hands the pixels over. It is called inside `scryport_poll()` when the request arrives, and it calls `scryport_frame_rgba` once:

```c
int scryport_frame_rgba(scryport_frame *frame, int32_t width, int32_t height, ptrdiff_t stride,
                        const void *pixels);
```

```c
/* Renderer.captureFrame: hand over the pixels of the frame that was just presented. */
static int capture(scryport_frame *frame, void *user) {
    const app *a = user;
    return scryport_frame_rgba(frame, WIDTH, HEIGHT, WIDTH * 4, a->pixels);
}
```

- The pixels are RGBA8, 4 bytes per pixel in the order R, G, B, A, the top row first. `stride` is the number of bytes from the start of one row to the start of the next, at least `width * 4` in absolute value, and it may be negative: for a buffer whose bottom row comes first (what `glReadPixels` gives), pass a pointer to the start of the top row (the last row in memory) and `-(ptrdiff_t)width * 4`. `pixels` has to stay valid only during the call.
- `scryport_frame_rgba` writes the file during the call (the supervisor names it; the adapter creates it with mode 0600 and never overwrites an existing file or follows a symbolic link) and returns 0, or -1 on failure: `width` or `height` below 1, more than 2^26 pixels (67,108,864), a row stride that cannot hold a row, `pixels` or `frame` NULL, a second call in the same request, or a write error. The callback returns 0 when it succeeded and anything else to fail the request; a callback that returns 0 without a successful call fails the request too.
- The request fails with an `adapter_error` and one of these messages: "the application failed to produce a frame" (the callback returned non-zero, or no successful call), "the frame is too large", "the frame size is invalid", or "the frame could not be written: <reason>" (`<reason>` is the `strerror` text). An existing file or symbolic link at the path gives "File exists", and the adapter never removes a file it did not create. A file that was started is removed again when the request fails.
- The write happens inside `poll`: 1.2 MB at 640x480, 8.3 MB at 1920x1080 (up to 256 MiB at the limit), a few milliseconds into the RAM-backed session directory. You pay it only when an agent asks for a frame.
- Give the adapter the pixels your application rendered. For a program that draws with OpenGL, read your own render target (a framebuffer object you rendered into, or a software framebuffer), not the default framebuffer after the buffer swap: the contents of the back buffer after presenting are undefined, so such a read can give a different picture from the one the user sees. The C fixture reads its X window with `XGetImage`, which is fine for a plain Xlib program but needs the whole window on the screen: on a screen smaller than the window the call fails with `BadMatch` and Xlib's default error handler ends the program. Keep the window inside the screen, or install your own X error handler.

`app`, `WIDTH`, `HEIGHT` and `pixels` belong to the program of section 5.1 (a made-up 280x44 framebuffer). The C fixture offers the same method with `--ext`, and the PNG it writes is the same as the X screenshot of its window (`compare` reports 0 differing pixels, see the runs in section 4).

### 3.6 Input events: `dispatch`

`scryport dispatch` hands input events to the application's own input handling without X, which is useful when a key is not on the X keyboard layout or the pointer must not move. Set `config.dispatch` to a function that takes one event at a time and feeds it into the same code your real input reaches. It is called inside `scryport_poll()`, once per event, in order:

```c
typedef struct scryport_event {
    scryport_event_type type;
    int32_t x, y;     /* pointer and wheel events: window pixels */
    int32_t button;   /* pointer_down, pointer_up: 1 left, 2 middle, 3 right; else 0 */
    int32_t dx, dy;   /* wheel: steps, dy > 0 is down, dx > 0 is right; else 0 */
    const char *key;  /* key_down, key_up: an X keysym name; else NULL */
    const char *text; /* text: UTF-8; else NULL */
} scryport_event;
```

`type` is one of `SCRYPORT_EVENT_POINTER_MOVE` (1), `POINTER_DOWN`, `POINTER_UP`, `WHEEL`, `KEY_DOWN`, `KEY_UP` and `TEXT` (7). Fields a type does not use are 0 or NULL. The function returns 0 when the application handled the event and anything else when it did not. This one (from the program of section 5.1) handles a left click on a button and the Escape key, and refuses everything else:

```c
/* Input.dispatchEvent: feed one event into the same code the real input would reach. */
static int dispatch(const scryport_event *event, void *user) {
    app *a = user;
    switch (event->type) {
    case SCRYPORT_EVENT_POINTER_DOWN:
        if (event->button != 1) {
            return 1; /* only the left button is handled: the request fails with this event's index */
        }
        for (int i = 0; i < 3; i++) {
            const scryport_rect *r = &a->buttons[i].rect;
            if (event->x >= r->x && event->x < r->x + r->width && event->y >= r->y &&
                event->y < r->y + r->height) {
                a->buttons[i].pushed = 1;
                a->last_action = a->buttons[i].label;
                char message[64];
                snprintf(message, sizeof message, "pushed %s", a->buttons[i].label);
                scryport_log(SCRYPORT_LOG_INFO, message);
            }
        }
        return 0;
    case SCRYPORT_EVENT_POINTER_MOVE:
    case SCRYPORT_EVENT_POINTER_UP:
        return 0;
    case SCRYPORT_EVENT_KEY_DOWN:
        if (event->key != NULL && strcmp(event->key, "Escape") == 0) {
            for (int i = 0; i < 3; i++) {
                a->buttons[i].pushed = 0;
            }
            scryport_log(SCRYPORT_LOG_WARN, "all buttons released");
            return 0;
        }
        return 1;
    default:
        return 1; /* wheel, text and the other keys are not handled */
    }
}
```

- The adapter checks the shape of every event before it delivers the first (the JSON types, the int32 range of the numbers, the button names, a non-empty `key`, no NUL byte in `key` or `text`, 1 to 64 events). A request with a bad event delivers nothing and gets `-32602` ("event 2: 'button' must be left, middle or right", ...). `scryport dispatch` has already checked the same things, and the ranges and key names, so this is a second line of defence for other clients.
- When your function returns non-zero for an event, the adapter stops. The earlier events stay delivered, the later ones are not delivered, and the request fails with the message "the application did not handle event <i> (<type>)" and `"data": {"index": i}` (`scryport dispatch` shows it as `adapter_error`, `details.data.index`). Return 0 for every event you accept, also one that changes nothing, such as `pointer_up`.
- `key` and `text` point into the adapter's memory and are valid only until the function returns. Copy them if you keep them.
- Your function runs in the frame, inside `poll`, on the thread that calls it. Most applications change their state in it and draw the result in the next frame, so agents follow a `dispatch` with `scryport wait frames`.

### 3.7 The log: `log` and `scryport_log`

Set `config.log = 1` and call `scryport_log` wherever your application logs. `scryport inspect log` and `scryport wait log` then show the entries, numbered, also after the application exited:

```c
#define SCRYPORT_LOG_DEBUG 0
#define SCRYPORT_LOG_INFO 1
#define SCRYPORT_LOG_WARN 2
#define SCRYPORT_LOG_ERROR 3
void scryport_log(int level, const char *message);
```

```c
scryport_log(SCRYPORT_LOG_INFO, "counter started");

char message[64];
snprintf(message, sizeof message, "pushed %s", a->buttons[i].label);
scryport_log(SCRYPORT_LOG_INFO, message);
```

- Call it after `scryport_init`, from the thread that calls `scryport_poll`, at any time, also from inside a callback. `message` is copied. A `level` outside 0 to 3 is taken as `SCRYPORT_LOG_INFO`.
- It does nothing when `message` is NULL, when `config.log` is 0, and when the adapter is not connected (`SCRYPORT_DEBUG_SOCKET` was not set, or the connection failed or ended), so an application started outside scryport collects nothing and the call is cheap to leave in.
- Entries wait in a queue of at most 1,000 until `scryport_poll` sends them, at most 256 per call and none while 1 MiB or more of earlier output is still unsent (checked before each entry), so a burst cannot end the connection. When the queue is full the new entry is dropped, and the number of dropped entries is sent with the next entry that is queued (as `dropped`). Entries logged before the supervisor subscribes are kept and sent after it has. A message of more than 65,536 bytes is cut at a character boundary and ends with `…`. Invalid UTF-8 is replaced with U+FFFD.
- The entry's `frame` is the number of `poll` calls so far, 0 before the first one. An entry reaches the supervisor in the `poll` after the call (the same `poll`, when it is made from a callback), so an agent that reads the log right after an action can be a moment early: `scryport wait log --since N --match REGEX` is the reliable way to wait for an entry.

## 4. What the methods return

| Method | CLI | Result |
| --- | --- | --- |
| `Application.getInfo` | `status`, `wait adapter` | `protocol`, adapter name `scryport-c` and version, your app name and version, `methods`. Answered in the first `poll` |
| `Runtime.getState` | `inspect state` | `{"frame": N, "state": <your object>}` |
| `Scene.getTree` | `inspect tree` | `{"frame": N, "nodes": [...], "truncated": bool}`. Each node: `id`, `type`, `parent` (the real parent or `null`), and `label`, `visible`, `bounds`, `child_count`, `props` when present |
| `Scene.getNode` | `inspect node ID` | `{"frame": N, "node": {...}}`; an unknown id is error `-32001` (`node_not_found`) |
| `Renderer.getMetrics` | `inspect metrics` | `{"frame": N, "fps", "frame_time_ms": {"last","avg","max"}, "extra": {...}}` |
| `Renderer.waitFrames` | `wait frames` | `{"frame": M}` after `count` further polls |
| `Renderer.captureFrame` | `inspect frame` | `{"frame": N, "width", "height", "format": "rgba8"}`; the pixels are in the file the supervisor named (section 3.5), which it turns into a PNG |
| `Input.dispatchEvent` | `dispatch` | `{"frame": N, "events": K}` after the events were delivered (section 3.6) |
| `Log.subscribe` | `inspect log`, `wait log` | `{"frame": N}`; then the entries follow as `Log.entryAdded` notifications (section 3.7) |

`frame` is the number of `poll` calls so far, counting from 1. For `waitFrames` with `count` N, a request read in poll k is answered in poll k+N: the reading poll is not counted. Requests with bad parameters get `-32602` (messages such as "'depth' must be a positive integer" and "'count' must be an integer from 1 to 600"); unknown methods `-32601` ("method not found: <method>"). A request that echoes text from the request in its message (an unknown method, an unknown node id) echoes at most 256 bytes of it, cut at a character boundary, followed by "…" when it was cut. The supervisor never sends such requests; the cut only keeps a hostile line from producing an answer over the size cap.

The methods that you did not switch on answer `-32601` ("method not found: Renderer.captureFrame", ...) and the commands report `method_not_supported`. The errors of the new ones are in sections 3.5 and 3.6; a request that is not shaped as the protocol says gets `-32602` ("'path' must be a string", "'path' must not contain a NUL byte", "'events' must be an array of 1 to 64 events").

The fixture, launched and asked (the whole tree, the same cut off at depth 1, one label, one node, a missing node):

```
$ scryport launch --width 800 --height 600 -- ./c-fixture
{"ok":true,"session":"default","display":":2","pid":3070499,"window":{"id":"0x400001","x":0,"y":0,"width":640,"height":480},"session_dir":"/run/user/1000/scryport/default"}
$ scryport wait adapter
{"ok":true,"session":"default","adapter":{"state":"connected","reason":null,"protocol":1,"name":"scryport-c","version":"0.1.0","app":{"name":"scryport-c-fixture","version":"0.1.0"},"methods":["Application.getInfo","Runtime.getState","Scene.getTree","Scene.getNode","Renderer.getMetrics","Renderer.waitFrames"],"connected_at_ms":1796898503534}}
$ scryport inspect tree
{"ok":true,"frame":4,"nodes":[{"id":"panel","type":"panel","parent":null,"label":"panel","visible":true,"bounds":{"x":0,"y":0,"width":640,"height":480},"screen_bounds":{"x":0,"y":0,"width":640,"height":480}},{"id":"box-0","type":"box","parent":"panel","label":"red","visible":true,"bounds":{"x":40,"y":180,"width":120,"height":120},"props":{"selected":false,"color":"#e53935"},"screen_bounds":{"x":40,"y":180,"width":120,"height":120}},...,{"id":"box-3","type":"box","parent":"panel","label":"yellow","visible":true,"bounds":{"x":490,"y":180,"width":120,"height":120},"props":{"selected":false,"color":"#fdd835"},"screen_bounds":{"x":490,"y":180,"width":120,"height":120}}],"truncated":false}
$ scryport inspect tree --depth 1
{"ok":true,"frame":5,"nodes":[{"id":"panel","type":"panel","parent":null,"label":"panel","visible":true,"bounds":{"x":0,"y":0,"width":640,"height":480},"child_count":4,"screen_bounds":{"x":0,"y":0,"width":640,"height":480}}],"truncated":false}
$ scryport inspect tree --label blue
{"ok":true,"frame":6,"nodes":[{"id":"box-2","type":"box","parent":"panel","label":"blue","visible":true,"bounds":{"x":340,"y":180,"width":120,"height":120},"props":{"selected":false,"color":"#1e88e5"},"screen_bounds":{"x":340,"y":180,"width":120,"height":120}}],"truncated":false}
$ scryport inspect node box-9
{"ok":false,"error":{"code":"node_not_found","message":"no node 'box-9'","details":{"code":-32001,"message":"no node 'box-9'"}}}
[exit=1]
```

Then select the blue box by clicking the centre of its `screen_bounds` (x 340 + 120/2 = 400, y 180 + 120/2 = 240), wait for the application to present the click, and read the result from the data:

```
$ scryport click 400 240
{"ok":true,"session":"default","position":{"x":400,"y":240},"button":"left","count":1}
$ scryport wait frames
{"ok":true,"frame":17}
$ scryport inspect state
{"ok":true,"frame":18,"state":{"selected":"box-2","clicks":1}}
$ scryport inspect state --pointer /selected
{"ok":true,"frame":19,"state":"box-2"}
$ scryport inspect node box-2
{"ok":true,"frame":20,"node":{"id":"box-2","type":"box","parent":"panel","label":"blue","visible":true,"bounds":{"x":340,"y":180,"width":120,"height":120},"props":{"selected":true,"color":"#1e88e5"},"screen_bounds":{"x":340,"y":180,"width":120,"height":120}}}
$ scryport inspect metrics
{"ok":true,"frame":21,"fps":61.58,"frame_time_ms":{"last":16.18,"avg":16.24,"max":16.67},"extra":{"boxes":4}}
$ scryport stop
{"ok":true,"session":"default","stopped":true}
```

The screenshot taken after the click shows the white frame around the blue box (`tests/c_adapter.rs` checks it pixel by pixel).

With `--ext` the fixture also offers the three optional methods (`tests/c_adapter_ext.rs`). The same box, selected by node instead of coordinates, with the log, the frame and a dispatched click (the session name is `default`; a start-up entry such as `started` may arrive a moment after `wait adapter`, so the first `inspect log` can be empty):

```
$ scryport launch --width 800 --height 600 -- ./c-fixture --ext
$ scryport wait adapter
{"ok":true,"session":"default","adapter":{"state":"connected","reason":null,"protocol":1,"name":"scryport-c","version":"0.1.0","app":{"name":"scryport-c-fixture","version":"0.1.0"},"methods":["Application.getInfo","Runtime.getState","Scene.getTree","Scene.getNode","Renderer.getMetrics","Renderer.waitFrames","Renderer.captureFrame","Input.dispatchEvent","Log.subscribe"],"connected_at_ms":1797007290030}}
$ scryport click --node box-2
{"ok":true,"session":"default","position":{"x":400,"y":240},"button":"left","count":1,"node":{"id":"box-2","frame":5,"screen_bounds":{"x":340,"y":180,"width":120,"height":120}}}
$ scryport wait log --since 1 --match 'selected box-2'
{"ok":true,"session":"default","entry":{"seq":2,"frame":5,"time_ms":1797007290094,"level":"info","message":"selected box-2"},"last_seq":2}
$ scryport inspect frame --output frame.png
{"ok":true,"session":"default","path":"/work/frame.png","width":640,"height":480,"frame":15}
$ scryport compare frame.png shot.png      # shot.png: screenshot --window of the same window
{"ok":true,"expected":"frame.png","actual":"shot.png","width":640,"height":480,"diff_pixels":0,"max_delta":0,"bbox":null,"threshold":0,"max_diff_pixels":0,"diff":null}
$ scryport dispatch '[{"type":"pointer_down","x":100,"y":240,"button":"left"},{"type":"pointer_up","x":100,"y":240,"button":"left"}]'
{"ok":true,"session":"default","frame":28,"events":2}
$ scryport dispatch '[{"type":"key_down","key":"Escape"},{"type":"text","text":"x"},{"type":"key_down","key":"Escape"}]'
{"ok":false,"error":{"code":"adapter_error","message":"the Debug Adapter returned an error: the application did not handle event 1 (text)","details":{"code":-32000,"message":"the application did not handle event 1 (text)","data":{"index":1}}}}
[exit=1]
$ scryport inspect log --since 3
{"ok":true,"session":"default","entries":[{"seq":4,"frame":34,"time_ms":1797007290551,"level":"info","message":"selection cleared"}],"last_seq":4,"missed":0,"truncated":false,"subscribed":true}
```

The failed `dispatch` delivered its first event (Escape cleared the selection, which is the `selection cleared` entry) and stopped at the `text` event, which the fixture does not handle; the third event was not delivered. Without `--ext` the same commands give `{"ok":false,"error":{"code":"method_not_supported","message":"the Debug Adapter does not support Renderer.captureFrame",...,"details":{"method":"Renderer.captureFrame"}}}` (exit 2).

## 5. A complete small example

This is a whole program without a window toolkit: three buttons in a made-up UI, with a loop that stands in for a frame loop. The `nanosleep` models a 60 FPS frame; with a real toolkit you would call `scryport_poll()` after presenting the frame. It is `counter.c` as it was compiled and run for this guide, and it is consistent with the fixture (`fixtures/c-adapter/app.c`): the same callback shapes, the same use of `user`, `scryport_node_props` and `more`.

```c
#define _POSIX_C_SOURCE 200809L /* nanosleep */

#include "scryport.h"

#include <time.h>

typedef struct button {
    const char *id;
    const char *label;
    scryport_rect rect;
    int pushed;
} button;

typedef struct app {
    long frame_count;
    const char *last_action; /* NULL: none */
    button buttons[3];
} app;

static int write_state(scryport_json *out, void *user) {
    const app *a = user;
    scryport_json_object_begin(out);
    scryport_json_key(out, "frame_count");
    scryport_json_int(out, a->frame_count);
    scryport_json_key(out, "last_action");
    scryport_json_string(out, a->last_action); /* NULL is written as null */
    scryport_json_object_end(out);
    return 0;
}

static void write_scene(scryport_scene *scene, void *user) {
    const app *a = user;
    for (int i = 0; i < 3; i++) {
        const button *b = &a->buttons[i];
        int more = scryport_node(scene, b->id, "button", b->label, 1, &b->rect, 0);
        scryport_json *props = scryport_node_props(scene); /* NULL: not part of the answer */
        if (props != NULL) {
            scryport_json_object_begin(props);
            scryport_json_key(props, "pushed");
            scryport_json_bool(props, b->pushed);
            scryport_json_object_end(props);
        }
        if (more == 0) {
            return;
        }
    }
}

static int write_metrics(scryport_json *extra, void *user) {
    (void)user;
    scryport_json_key(extra, "buttons");
    scryport_json_int(extra, 3);
    return 0;
}

int main(void) {
    app a = {0};
    a.buttons[0] = (button){"button-0", "open", {10, 10, 80, 24}, 0};
    a.buttons[1] = (button){"button-1", "save", {100, 10, 80, 24}, 0};
    a.buttons[2] = (button){"button-2", "quit", {190, 10, 80, 24}, 0};

    scryport_config config = {0};
    config.app_name = "counter";
    config.app_version = "0.1.0";
    config.state = write_state;
    config.scene = write_scene;
    config.metrics = write_metrics;
    config.user = &a;
    scryport_init(&config);

    while (a.frame_count < 100000) {
        a.frame_count++;
        /* ... handle input, update the buttons, draw ... */
        struct timespec frame = {0, 16 * 1000 * 1000};
        nanosleep(&frame, NULL);
        scryport_poll();
    }
    scryport_shutdown();
    return 0;
}
```

Build it and look at it from the shell:

```
$ cc -std=c11 -Wall -Wextra -Wpedantic -Werror -O1 -g -Iadapters/c counter.c adapters/c/scryport.c -o counter
$ scryport launch --no-wait -- ./counter   # this sketch has no window, so do not wait for one
{"ok":true,"session":"default","display":":2","pid":3070547,"window":null,"session_dir":"/run/user/1000/scryport/default"}
$ scryport wait adapter
{"ok":true,"session":"default","adapter":{"state":"connected","reason":null,"protocol":1,"name":"scryport-c","version":"0.1.0","app":{"name":"counter","version":"0.1.0"},"methods":["Application.getInfo","Runtime.getState","Scene.getTree","Scene.getNode","Renderer.getMetrics","Renderer.waitFrames"],"connected_at_ms":1796898504109}}
$ scryport inspect tree --type button
{"ok":true,"frame":2,"nodes":[{"id":"button-0","type":"button","parent":null,"label":"open","visible":true,"bounds":{"x":10,"y":10,"width":80,"height":24},"props":{"pushed":false},"screen_bounds":null},{"id":"button-1",...},{"id":"button-2",...}],"truncated":false}
$ scryport inspect state --pointer /frame_count
{"ok":true,"frame":3,"state":3}
$ scryport inspect metrics
{"ok":true,"frame":4,"fps":61.58,"frame_time_ms":{"last":16.37,"avg":16.24,"max":16.37},"extra":{"buttons":3}}
$ scryport stop
{"ok":true,"session":"default","stopped":true}
```

`screen_bounds` is `null` because this sketch has no window (it is the node's `bounds` moved by the main window's position). For a graphical application the commands are the same, without `--no-wait`.

### 5.1 The same program with the optional methods

`counter.c` with an `unsigned char pixels[HEIGHT][WIDTH][4]` in `app` (a made-up 280x44 framebuffer that a `draw` function fills once per frame: a button is grey, and red once it was pushed), the `capture` and `dispatch` functions of sections 3.5 and 3.6 and `config.capture = capture; config.dispatch = dispatch; config.log = 1;` was compiled with the flags of section 1 and run. Pushing the button `save` with the left button (a point inside its rectangle, window pixels), then with the right button, which `dispatch` refuses, and releasing everything with Escape:

```
$ scryport launch --no-wait -- ./counter-ext
$ scryport inspect frame --output counter.png
{"ok":true,"session":"default","path":"/work/counter.png","width":280,"height":44,"frame":2}
$ scryport dispatch '{"type":"pointer_down","x":120,"y":20,"button":"left"}'
{"ok":true,"session":"default","frame":3,"events":1}
$ scryport dispatch '{"type":"pointer_down","x":120,"y":20,"button":"right"}'
{"ok":false,"error":{"code":"adapter_error","message":"the Debug Adapter returned an error: the application did not handle event 0 (pointer_down)","details":{"code":-32000,"message":"the application did not handle event 0 (pointer_down)","data":{"index":0}}}}
[exit=1]
$ scryport dispatch '{"type":"key_down","key":"Escape"}'
{"ok":true,"session":"default","frame":5,"events":1}
$ scryport inspect log
{"ok":true,"session":"default","entries":[{"seq":1,"frame":0,"time_ms":1797007290900,"level":"info","message":"counter started"},{"seq":2,"frame":3,"time_ms":1797007290916,"level":"info","message":"pushed save"},{"seq":3,"frame":5,"time_ms":1797007290948,"level":"warn","message":"all buttons released"}],"last_seq":3,"missed":0,"truncated":false,"subscribed":true}
$ scryport inspect state
{"ok":true,"frame":6,"state":{"frame_count":6,"last_action":"save"}}
```

Built with `-DSCRYPORT_ADAPTER=0` (section 6) the same source compiles and runs, the string `SCRYPORT_DEBUG_SOCKET` is not in the executable (`grep -c` prints 0), and scryport sees no adapter.

## 6. Enabling and disabling

The adapter is on by default. Compile `scryport.c` with `-DSCRYPORT_ADAPTER=0` to turn it off:

| Build | Result |
| --- | --- |
| default (`SCRYPORT_ADAPTER` 1) | The adapter is compiled in. It connects only when `SCRYPORT_DEBUG_SOCKET` is set. |
| `-DSCRYPORT_ADAPTER=0` | Every function is empty. The socket code is not compiled in, and the string `SCRYPORT_DEBUG_SOCKET` is not in the executable. `scryport_node` returns 0, `scryport_skip_children` returns 1, `scryport_node_props` returns NULL, `scryport_frame_rgba` returns -1 and `scryport_log` does nothing (the `capture` and `dispatch` callbacks are never called). The header is the same, so your code does not change. Use it for release builds. |

The default is 1, not tied to `NDEBUG` or any debug flag: a release build would silently lose the adapter otherwise. The fixture is built both ways. To check an executable, `grep -c` prints the number of matching lines:

```
$ cc -std=c11 -Wall -Wextra -Wpedantic -Werror -O1 -g -Iadapters/c -DSCRYPORT_ADAPTER=0 fixtures/c-adapter/app.c adapters/c/scryport.c -lX11 -o c-fixture-off
$ grep -c SCRYPORT_DEBUG_SOCKET ./c-fixture ./c-fixture-off
./c-fixture:1
./c-fixture-off:0
```

The compiled-out program starts and works, and scryport sees no adapter:

```
$ scryport status
{"ok":true,...,"adapter":{"state":"waiting","reason":null,"protocol":null,"name":null,"version":null,"app":null,"methods":null,"connected_at_ms":null}}
$ scryport wait adapter --timeout 1500
{"ok":false,"error":{"code":"timeout","message":"no Debug Adapter connected within 1500 ms","hint":"the application may not embed a Debug Adapter, or has not started it yet; increase --timeout","details":{"timeout_ms":1500}}}
[exit=4]
```

### Behaviour without `SCRYPORT_DEBUG_SOCKET`

When the environment variable is unset or empty (the application was started outside scryport), `scryport_init` does nothing: it creates no socket, `poll` and `shutdown` return at once, and the callbacks are never called. You can leave the three calls in production code that is built with the adapter, and the cost is one environment lookup at start-up.

## 7. Threads, memory and what the adapter touches

- **Threads.** The adapter has no threads and no locks, and is not thread safe. Call `init`, `poll` and `shutdown` from one thread (the one that runs the frame loop); your callbacks run on that thread, inside `poll`. There is one adapter instance per process. If your application renders on another thread, call `poll` from the thread whose frames you want counted and make the state you report safe to read from there.
- **Memory.** Only `malloc` and friends. The adapter does not use any of your allocators and never frees your memory. The strings of the config and of each node are copied. The memory of one `poll` (the request trees and the answer) is released at the end of that `poll`; the connection's buffers are released by `shutdown`. A failed allocation while handling a request is answered with `-32603` ("out of memory") and the application keeps running.
- **Large request lines.** The parser reads a request into a tree before handling it, which in the worst case needs about 36 times the size of the line (a 16 MiB line of nothing but `0,` array elements peaked at about 590 MB in the final review). scryport's supervisor sends small requests only, so this matters only with a hostile peer; a line over 16 MiB closes the connection. If your target has little memory and you do not trust the peer, you can compile the adapter out.
- **Behaviour on trouble.** A failed connect, a disconnect, an incoming line over 16 MiB, or a backlog of 64 MiB of unsent data makes the adapter inert for the rest of the run. The application keeps running unaffected. Sends use `MSG_NOSIGNAL` (or `SO_NOSIGPIPE` on a system that has it instead; the build stops with an `#error` if a system has neither), so a stopped supervisor cannot kill the application with `SIGPIPE`, and the socket is close-on-exec and non-blocking.
- **Callbacks must be quick and must not block.** They run in the frame. Do not call `scryport_*` functions other than the writers and scene functions from them (`init`, `poll` and `shutdown` are ignored there). The exceptions are `scryport_frame_rgba`, which only the `capture` callback calls, and `scryport_log`, which any callback may call.
- **Files and memory of the optional methods.** `capture` writes a file of `width * height * 4` bytes into the session directory during `poll` and removes it when the request fails; the supervisor removes it after it has read it. `scryport_log` allocates a queue of up to 1,000 entries on the first entry (freed by `scryport_shutdown`).

## 8. C++ and other languages

**C++.** The header is wrapped in `extern "C"` and compiles as C++ (`make check` builds and links a C++17 program with `-Wall -Wextra -Werror`). Compile `scryport.c` as C, not as C++: build it with a C compiler, or link `libscryport.a`. A callback is a plain function or a lambda without captures, and `user` carries your object:

```cpp
static int write_state(scryport_json *out, void *user) {
    const auto *counter = static_cast<const Counter *>(user);
    scryport_json_object_begin(out);
    scryport_json_key(out, "frames");
    scryport_json_int(out, counter->frames);
    scryport_json_object_end(out);
    return 0;
}
...
scryport_config config{};
config.app_name = "counter-cxx";
config.state = write_state;
config.user = &counter;
scryport_init(&config);
```

```
$ c++ -std=c++17 -Wall -Wextra -Werror -O1 -Iadapters/c counter_cxx.cpp adapters/c/build/libscryport.a -o counter-cxx
$ scryport launch --no-wait -- ./counter-cxx
$ scryport wait adapter
{"ok":true,"session":"default","adapter":{"state":"connected",...,"app":{"name":"counter-cxx","version":"0.1.0"},"methods":["Application.getInfo","Runtime.getState","Renderer.getMetrics","Renderer.waitFrames"],...}}
$ scryport inspect state
{"ok":true,"frame":2,"state":{"frames":1}}
```

Exceptions must not leave a callback (the adapter is C code and does not unwind). The `methods` list shows what the config offers: this program gave no `scene`.

**Other languages.** Anything that can call C functions and hand over a C function pointer can embed the adapter by linking `libscryport.a` (or compiling `scryport.c` into the build): for example Zig or Rust (`extern "C"` declarations and `extern "C" fn` callbacks). You declare the structs and functions of `scryport.h` in the language's own way (the structs are plain C structs: `scryport_rect` is four `int32_t`, `scryport_event` is a type, five `int32_t` and two string pointers, `scryport_config` is two string pointers, three function pointers, one `void *`, two more function pointers and one `int`, in the order of the header), keep the rules of sections 2 and 3 (one thread, `poll` once per frame, callbacks run inside `poll`), and link libc only. This repository does not ship bindings and tests only C and C++ callers; there is no adapter for those languages beyond this C one. For Odin applications use the [Odin adapter](./odin-adapter.md), which reports state without a hand-written writer.

## 9. Security: what you expose is your responsibility

`scryport inspect` returns whatever your `state`, `props` and `metrics` callbacks write, to anyone who can run it for the session. The socket is private to the user (created by the supervisor as `0600` in a `0700` session directory), and the adapter is inert outside scryport, but scryport does not filter what you report. Do not put secrets in them: tokens, passwords, keys, personal data, the contents of private documents. Report identifiers and flags rather than payloads. For production builds, compile the adapter out with `-DSCRYPORT_ADAPTER=0`.

The same holds for the frame, the log and the input: `inspect frame` returns what your `capture` callback hands over, and `inspect log` what you pass to `scryport_log`, to anyone who can run them for the session. The reverse also holds: the adapter treats the supervisor's messages as input to validate (size cap, JSON syntax, nesting depth, parameter types) and never executes anything on request. It cannot change your state or call your code except through the callbacks you gave it: `state`, `scene`, `metrics`, and, if you set them, `capture` (read-only) and `dispatch`. `dispatch` is the one door that changes the application: an agent that can run `scryport dispatch` can feed it events, as it can already through X with `scryport click` and `scryport key`. Leave `capture`, `dispatch` and `log` unset in builds that you ship, or compile the adapter out.

## 10. Troubleshooting

Start with `scryport status`: the `adapter` object tells you what the supervisor sees.

| Symptom | Likely cause |
| --- | --- |
| `adapter.state` stays `waiting`, `wait adapter` returns `timeout` | `scryport_init` was never reached or `scryport_poll` is never called (the handshake is answered inside the first `poll`); the build used `-DSCRYPORT_ADAPTER=0`; the application did not get the environment (started without `scryport launch`, or your own code clears it) |
| `adapter.state` is `closed`, `reason` `disconnected` | The adapter gave up (write backlog over 64 MiB, an incoming line over 16 MiB) or the application closed it with `scryport_shutdown()`. The adapter does not reconnect: relaunch |
| `closed`, `reason` `protocol_error` | The adapter wrote something that is not valid protocol (for example a mismatched copy of the files) |
| `closed`, `reason` `version_mismatch` | The adapter reports a protocol version this scryport does not support. Update scryport or the adapter files |
| `inspect` returns `method_not_supported` | You did not give that method what it needs (section 3). `status` lists `adapter.methods` |
| `inspect frame`, `dispatch`, `inspect log` or `wait log` returns `method_not_supported` | `config.capture`, `config.dispatch` or `config.log` is not set (sections 3.5 to 3.7), or the program was built without them |
| `inspect frame` is `adapter_error`: "the application failed to produce a frame" | The `capture` callback returned non-zero, or returned 0 without a successful `scryport_frame_rgba` call (a call that returned -1 counts) |
| `inspect frame` is `adapter_error`: "the frame size is invalid" or "the frame is too large" | A width or height below 1, a `stride` smaller than `width * 4` (in absolute value), or more than 2^26 pixels |
| `inspect frame` is `adapter_error` with `details.reason` `invalid_frame` | The adapter's answer and the file disagree: something else wrote to or removed the file in the session directory, or `scryport.c` and `scryport.h` are not from the same checkout. The message says which check failed, and `adapter.log` shows the exchange |
| `dispatch` is `adapter_error`: "the application did not handle event <i> (<type>)" | The `dispatch` callback returned non-zero for that event (`details.data.index`). The earlier events were delivered. Return 0 for events you accept, also those that change nothing |
| `inspect log` is empty, or lacks the start-up entries, with `subscribed` true | The entries were logged before `scryport_init`, or `config.log` is 0, or they have not arrived yet (they travel in `scryport_poll`: use `wait log`) |
| `inspect log` shows `dropped` or `missed` | `dropped`: the application logged more than the adapter's queue of 1,000 between two polls. `missed`: the supervisor's buffer (10,000 entries, 8 MiB) pushed old entries out |
| Crashes or odd values after updating `scryport.c` or `scryport.h` | The config struct grew (section 3). Rebuild every object that includes `scryport.h` |
| `inspect` returns `timeout` | The application is not calling `scryport_poll` (blocked, hung, or the main loop does not reach it) |
| `adapter_error` with code `-32000` | A callback returned non-zero or misused the writer (section 3.1): a `double` that is NaN or infinite, a missing key, an unclosed container, invalid JSON or an out-of-range number in `scryport_json_raw`. Or, with the message "result exceeds the 16 MiB message limit", the response was too large: lower `--limit` or shrink `props` |
| `adapter_error` with `-32603` | An allocation failed inside the adapter (section 7) |
| `inspect tree` returns no nodes | Nothing matched the filters, or `scene` passes `bounds = NULL` everywhere. Run it without filters |
| Nodes found but `click` at their centre misses | `bounds` are not in window pixels, or computed before the frame was drawn, or the window is not where the CLI thinks. Check `screen_bounds` against a screenshot |
| `screen_bounds` is `null` | The application has no main window yet (no window was shown, as in the counter sketch) |
| Frame hitches while inspecting | A huge `--limit`, a large scene without `scryport_skip_children`, or large `props`. Keep `props` small; the adapter encodes only returned nodes |
| The program does not compile | Include the header's directory (`-I`), compile `scryport.c` as C11 (not C++), and add `#define _POSIX_C_SOURCE 200809L` to your own POSIX calls under `-std=c11`. A system that has neither `MSG_NOSIGNAL` nor `SO_NOSIGPIPE` stops with an `#error` on purpose |

`adapter.log` in the session directory (its path is under `session_dir` in the `launch` and `status` output) records every message exchanged with the adapter in both directions (each cut at 4 KiB, the file at 16 MiB) and the connection events: connect, handshake, close and why, and responses dropped because the CLI had given up. Read it with `cat` to see exactly what your adapter sent. If the file does not exist or has no connection line, the adapter never reached the supervisor: look at the first row of the table.
