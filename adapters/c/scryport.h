/*
 * The scryport Debug Adapter for C and C++ applications (Debug Protocol 1, see
 * doc/debug-protocol.md).
 *
 * Embedding: call scryport_init() once after the application is set up (the window exists), call
 * scryport_poll() once per frame right after the frame was presented, and call scryport_shutdown()
 * at exit. Compile scryport.c into the application or link libscryport.a.
 *
 * The adapter does nothing unless the environment variable SCRYPORT_DEBUG_SOCKET is set and not
 * empty, that is, unless the application was started by `scryport launch`. It depends on libc only,
 * has no threads, and runs every callback inside scryport_poll() on the calling thread. Compiling
 * scryport.c with -DSCRYPORT_ADAPTER=0 turns every function into an empty one and compiles no socket
 * code at all (the default is 1; it does not depend on NDEBUG).
 *
 * All strings are NUL-terminated UTF-8. Invalid UTF-8 is replaced with U+FFFD when it is written.
 *
 * Optional methods of Phase 5 (doc/phase5.md section 6): Renderer.captureFrame (config.capture),
 * Input.dispatchEvent (config.dispatch) and Log.subscribe (config.log, with scryport_log()). The
 * adapter offers a method only when its config field is set. scryport_config grew at its end: an
 * object compiled with an older scryport.h must not be linked with a newer scryport.c or
 * libscryport.a (rebuild it).
 */
#ifndef SCRYPORT_H
#define SCRYPORT_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define SCRYPORT_C_ADAPTER_NAME "scryport-c"
#define SCRYPORT_C_ADAPTER_VERSION "0.1.0"

/* A rectangle in window pixels, origin at the top-left corner of the window. */
typedef struct scryport_rect {
    int32_t x, y, width, height;
} scryport_rect;

/* A JSON writer, owned by the adapter. A pointer is valid only inside the callback it was passed to
 * (or, for scryport_node_props(), until the next scene call, see there). Every scryport_json_*
 * function does nothing when given NULL. */
typedef struct scryport_json scryport_json;

/* The scene builder of one request, owned by the adapter and valid only inside the scene callback. */
typedef struct scryport_scene scryport_scene;

/* Writes the application state: exactly one JSON object into `out`. Returns 0 on success. Any other
 * return value fails the request. */
typedef int (*scryport_state_fn)(scryport_json *out, void *user);

/* Describes the scene with scryport_node() and its companions. */
typedef void (*scryport_scene_fn)(scryport_scene *scene, void *user);

/* Writes application-defined metrics: `extra` is an open JSON object, write key/value pairs into it
 * (zero or more) and do not close it. Returns 0 on success. Any other value fails the request. */
typedef int (*scryport_metrics_fn)(scryport_json *extra, void *user);

/* The frame of one Renderer.captureFrame request, owned by the adapter and valid only inside the
 * capture callback. */
typedef struct scryport_frame scryport_frame;

/* Hands the pixels of the frame that was just presented to scryport_frame_rgba(), exactly once.
 * Returns 0 on success. Any other return value fails the request. */
typedef int (*scryport_capture_fn)(scryport_frame *frame, void *user);

/* The kinds of input event of Input.dispatchEvent. */
typedef enum scryport_event_type {
    SCRYPORT_EVENT_POINTER_MOVE = 1,
    SCRYPORT_EVENT_POINTER_DOWN = 2,
    SCRYPORT_EVENT_POINTER_UP = 3,
    SCRYPORT_EVENT_WHEEL = 4,
    SCRYPORT_EVENT_KEY_DOWN = 5,
    SCRYPORT_EVENT_KEY_UP = 6,
    SCRYPORT_EVENT_TEXT = 7
} scryport_event_type;

/* One input event. The strings are valid only during the callback. */
typedef struct scryport_event {
    scryport_event_type type;
    int32_t x, y;     /* pointer and wheel events: window pixels */
    int32_t button;   /* pointer_down, pointer_up: 1 left, 2 middle, 3 right; else 0 */
    int32_t dx, dy;   /* wheel: steps, dy > 0 is down, dx > 0 is right; else 0 */
    const char *key;  /* key_down, key_up: an X keysym name; else NULL */
    const char *text; /* text: UTF-8; else NULL */
} scryport_event;

/* Feeds one event into the application's input handling. Returns 0 when the application handled
 * it, anything else when it did not (the remaining events of the request are then not delivered). */
typedef int (*scryport_dispatch_fn)(const scryport_event *event, void *user);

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

/*
 * Connects to the supervisor, once, when SCRYPORT_DEBUG_SOCKET is set and not empty. There is no
 * retry and no reconnection: a failed connect leaves the adapter inert, and so does a lost
 * connection. The strings of `config` are copied; `config` itself need not outlive the call (NULL is
 * the same as an all-zero config). Call it after the application has been set up, from the thread
 * that calls scryport_poll(). A second call closes the previous connection first and starts over.
 */
void scryport_init(const scryport_config *config);

/*
 * Call exactly once per frame, right after the frame was presented. Reads the requests, runs the
 * callbacks, answers, and writes what the socket accepts. It never blocks. It does nothing when the
 * adapter is inert, before scryport_init(), after scryport_shutdown(), and when called from inside a
 * callback.
 */
void scryport_poll(void);

/*
 * Writes the frame of a Renderer.captureFrame request: raw RGBA8 pixels, 4 bytes per pixel in the
 * order R, G, B, A, top row first. Call it exactly once, from the capture callback.
 *
 *   width, height  at least 1, and at most 2^26 pixels (width * height) in all
 *   stride         the number of bytes from the start of one row to the start of the row below
 *                  it, at least width * 4 in absolute value. It may be negative: for a buffer that
 *                  stores the bottom row first pass the start of the top row and -(width * 4)
 *   pixels         the first (top) row; it needs to stay valid only during the call
 *
 * The file is written during the call (the adapter creates it, never overwriting an existing file
 * or following a symbolic link, and removes it again when the request fails). Returns 0 on success
 * and -1 on failure: sizes out of range, a second call, a write error, or a NULL frame. `frame` is
 * valid only inside the capture callback it was passed to. A callback that returns 0 without a
 * successful call still fails the request.
 */
int scryport_frame_rgba(scryport_frame *frame, int32_t width, int32_t height, ptrdiff_t stride,
                        const void *pixels);

#define SCRYPORT_LOG_DEBUG 0
#define SCRYPORT_LOG_INFO 1
#define SCRYPORT_LOG_WARN 2
#define SCRYPORT_LOG_ERROR 3

/*
 * Queues one log entry for the supervisor (`scryport inspect log`, `scryport wait log`). `level` is
 * one of the SCRYPORT_LOG_* values (any other value is taken as SCRYPORT_LOG_INFO); `message` is
 * copied. Call it after scryport_init(), from the thread that calls scryport_poll(), at any time
 * (also from inside a callback). It does nothing when `message` is NULL, when config.log is 0, and
 * when the adapter is not connected, so an application started outside scryport never collects
 * entries.
 *
 * At most 1,000 entries wait to be sent (further ones are dropped and counted, the count is sent
 * with the next entry that is queued), scryport_poll() sends at most 256 per call and none while 1
 * MiB of earlier output is still unsent, and a message is cut at a UTF-8 boundary to 65,536 bytes
 * (plus U+2026). Entries logged before the supervisor subscribes are kept and sent afterwards.
 */
void scryport_log(int level, const char *message);

/* Closes the connection and frees everything the adapter holds. Safe to call at any time and
 * repeatedly (not from inside a callback). scryport_poll() does nothing afterwards. */
void scryport_shutdown(void);

/*
 * Emits one scene node, in pre-order, as a child of the node whose scryport_begin_children() scope
 * is open (a top-level node outside any scope). Call it only from the scene callback.
 *
 *   id        the node id: unique in the scene, stable across frames; must not be NULL
 *   type      the node kind; must not be NULL
 *   label     a human-readable name, or NULL for none
 *   visible   nonzero when the node was drawn in this frame
 *   bounds    the rectangle drawn in this frame, or NULL for none
 *   children  the number of direct children when you know it cheaply, else -1; it lets the adapter
 *             skip walking the children when only their count is needed
 *
 * The strings and `bounds` are copied during the call, so they may be temporary. Returns 0 when the
 * request has been answered completely: the application may stop walking its scene (it is always
 * correct to go on, the further calls are ignored). The adapter applies root, depth, limit, type
 * and label itself.
 *
 * The node's props are written, if wanted, through scryport_node_props() right after this call,
 * even when it returned 0 (a request for one node returns 0 for that very node, which is part of
 * the answer).
 */
int scryport_node(scryport_scene *scene, const char *id, const char *type, const char *label,
                  int visible, const scryport_rect *bounds, int children);

/*
 * Returns the writer for the props of the node emitted last, or NULL when that node is not part of
 * the result (filtered out, too deep, over the limit, not the node asked for), so a NULL tells the
 * application not to compute props at all. Otherwise write exactly one JSON object into it. Not
 * calling it, or calling it and writing nothing, gives a node without `props`. Anything else than
 * one complete object fails the request. The writer is valid until the next scryport_node(),
 * scryport_begin_children() or scryport_end_children() call (or the end of the callback).
 * The same writer is returned when it is called again for the same node.
 */
scryport_json *scryport_node_props(scryport_scene *scene);

/* The nodes emitted until the matching scryport_end_children() are the children of the node
 * emitted last. */
void scryport_begin_children(scryport_scene *scene);
void scryport_end_children(scryport_scene *scene);

/* Returns nonzero when the request needs nothing from the descendants of the node emitted last, so
 * the application may skip walking them (it is always correct to emit them anyway). */
int scryport_skip_children(scryport_scene *scene);

/*
 * The JSON writer. A value is written with the functions below: inside an object a scryport_json_key()
 * comes first and every value needs one, inside an array values follow each other. Misuse (a key
 * outside an object, a value without a key, two keys in a row, a mismatched close, a second top-level
 * value, a non-finite double, invalid JSON passed to scryport_json_raw(), nesting deeper than 64, a
 * container still open when the callback returns) puts the writer into a failed state; later calls
 * do nothing and the request fails with a -32000 error. The application keeps running.
 */
void scryport_json_object_begin(scryport_json *w);
void scryport_json_object_end(scryport_json *w);
void scryport_json_array_begin(scryport_json *w);
void scryport_json_array_end(scryport_json *w);
void scryport_json_key(scryport_json *w, const char *key);
void scryport_json_string(scryport_json *w, const char *value); /* NULL is written as null */
void scryport_json_int(scryport_json *w, int64_t value);
void scryport_json_uint(scryport_json *w, uint64_t value);
/* Written with 17 significant digits (it round-trips) and always with '.' as the decimal separator,
 * whatever LC_NUMERIC is. NaN and infinity fail the writer. */
void scryport_json_double(scryport_json *w, double value);
void scryport_json_bool(scryport_json *w, int value);
void scryport_json_null(scryport_json *w);
/* Embeds one complete JSON value (UTF-8, `length` bytes, no NUL needed), for applications that
 * already have a JSON library. It is validated first; white space outside strings is dropped so the
 * message stays one line. */
void scryport_json_raw(scryport_json *w, const char *json, size_t length);

#ifdef __cplusplus
}
#endif

#endif /* SCRYPORT_H */
