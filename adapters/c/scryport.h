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

typedef struct scryport_config {
    const char *app_name;        /* NULL is "" */
    const char *app_version;     /* NULL is "" */
    scryport_state_fn state;     /* NULL: Runtime.getState is not offered */
    scryport_scene_fn scene;     /* NULL: Scene.getTree and Scene.getNode are not offered */
    scryport_metrics_fn metrics; /* NULL: extra is {} */
    void *user;                  /* passed to every callback */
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
