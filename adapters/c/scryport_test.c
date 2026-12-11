/*
 * Unit tests of the scryport C adapter. The program is a fake supervisor: every test creates a
 * temporary directory, listens on a Unix socket there, points SCRYPORT_DEBUG_SOCKET at it, calls
 * scryport_init(), accepts the connection, writes request lines, calls scryport_poll() and reads the
 * responses. It uses only the public API, sockets and libc, and runs in one thread: whenever a
 * write would block, the test polls the adapter and drains its answers.
 *
 * Build: cc -std=c11 -Wall -Wextra -Wpedantic -Werror scryport_test.c scryport.c
 * With -DSCRYPORT_TEST_DISABLED it checks the compiled-out adapter (scryport.c built with
 * -DSCRYPORT_ADAPTER=0) instead.
 */
#define _POSIX_C_SOURCE 200809L

/* See scryport.c: a hardened toolchain must not fail an unoptimised build. */
#if defined(_FORTIFY_SOURCE) && !defined(__OPTIMIZE__)
#undef _FORTIFY_SOURCE
#endif

#include "scryport.h"

#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <locale.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/un.h>
#include <time.h>
#include <unistd.h>

#define ENV_SOCKET "SCRYPORT_DEBUG_SOCKET"
#define MAX_LINE ((size_t)16 * 1024 * 1024)

static int g_checks;
static int g_failures;
static const char *g_test = "";
static int g_case; /* the index of the case of a table-driven test, for the failure message */

static void fail_at(int line, const char *what)
{
    fprintf(stderr, "FAIL %s (case %d), line %d: %s\n", g_test, g_case, line, what);
    g_failures++;
}

#define CHECK(cond)                                                                                \
    do {                                                                                           \
        g_checks++;                                                                                \
        if (!(cond)) {                                                                             \
            fail_at(__LINE__, #cond);                                                              \
        }                                                                                          \
    } while (0)

#define REQUIRE(cond)                                                                              \
    do {                                                                                           \
        g_checks++;                                                                                \
        if (!(cond)) {                                                                             \
            fail_at(__LINE__, #cond);                                                              \
            return;                                                                                \
        }                                                                                          \
    } while (0)

static void check_has(int line, const char *got, const char *part)
{
    g_checks++;
    if (strstr(got, part) == NULL) {
        char msg[1200];
        snprintf(msg, sizeof msg, "expected to contain: %s\n  got: %.600s", part, got);
        fail_at(line, msg);
    }
}

static void check_str(int line, const char *got, const char *want)
{
    g_checks++;
    if (strcmp(got, want) != 0) {
        char msg[1500];
        snprintf(msg, sizeof msg, "expected: %.600s\n  got: %.600s", want, got);
        fail_at(line, msg);
    }
}

static void check_int(int line, long long got, long long want)
{
    g_checks++;
    if (got != want) {
        char msg[100];
        snprintf(msg, sizeof msg, "expected %lld, got %lld", want, got);
        fail_at(line, msg);
    }
}

#define CHECK_HAS(got, part) check_has(__LINE__, (got), (part))
#define CHECK_STR(got, want) check_str(__LINE__, (got), (want))
#define CHECK_INT(got, want) check_int(__LINE__, (long long)(got), (long long)(want))

static void sleep_ms(long ms)
{
    struct timespec t;
    t.tv_sec = ms / 1000;
    t.tv_nsec = (ms % 1000) * 1000000L;
    nanosleep(&t, NULL);
}

#ifdef SCRYPORT_TEST_DISABLED

/* ==== the compiled-out adapter ================================================================== */

static int disabled_calls;

static int disabled_capture(scryport_frame *frame, void *user)
{
    (void)frame;
    (void)user;
    disabled_calls++;
    return 0;
}

static int disabled_dispatch(const scryport_event *event, void *user)
{
    (void)event;
    (void)user;
    disabled_calls++;
    return 0;
}

static int disabled_state(scryport_json *out, void *user)
{
    (void)out;
    (void)user;
    disabled_calls++;
    return 0;
}

int main(void)
{
    char dir[160];
    char path[200];
    struct sockaddr_un addr;
    int lfd, fd;
    scryport_config config;
    const char *tmp = getenv("TMPDIR");

    snprintf(dir, sizeof dir, "%s/scryport-off-XXXXXX", tmp != NULL && tmp[0] != '\0' ? tmp : "/tmp");
    if (mkdtemp(dir) == NULL) {
        perror("mkdtemp");
        return 1;
    }
    snprintf(path, sizeof path, "%s/d.sock", dir);
    memset(&addr, 0, sizeof addr);
    addr.sun_family = AF_UNIX;
    if (strlen(path) >= sizeof addr.sun_path) {
        fprintf(stderr, "the temporary path is too long for a socket: %s\n", path);
        return 1;
    }
    memcpy(addr.sun_path, path, strlen(path));
    lfd = socket(AF_UNIX, SOCK_STREAM, 0);
    if (lfd == -1 || bind(lfd, (struct sockaddr *)&addr, sizeof addr) != 0 || listen(lfd, 4) != 0) {
        perror("listen");
        return 1;
    }
    fcntl(lfd, F_SETFL, O_NONBLOCK);
    setenv(ENV_SOCKET, path, 1);

    memset(&config, 0, sizeof config);
    config.app_name = "off";
    config.state = disabled_state;
    config.capture = disabled_capture;
    config.dispatch = disabled_dispatch;
    config.log = 1;
    scryport_init(&config);
    scryport_poll();
    scryport_poll();
    CHECK(scryport_node(NULL, "a", "t", NULL, 1, NULL, -1) == 0);
    CHECK(scryport_skip_children(NULL) == 1);
    CHECK(scryport_node_props(NULL) == NULL);
    scryport_begin_children(NULL);
    scryport_end_children(NULL);
    scryport_json_object_begin(NULL);
    scryport_json_raw(NULL, "1", 1);
    CHECK_INT(scryport_frame_rgba(NULL, 1, 1, 4, "abcd"), -1);
    scryport_log(SCRYPORT_LOG_INFO, "nothing");
    scryport_log(7, NULL);
    sleep_ms(2);
    fd = accept(lfd, NULL, NULL);
    CHECK_INT(fd, -1); /* the compiled-out adapter never connects */
    CHECK_INT(disabled_calls, 0);
    CHECK_HAS(path, "d.sock");
    CHECK_STR(config.app_name, "off");
    scryport_shutdown();

    if (fd != -1) {
        close(fd);
    }
    close(lfd);
    unlink(path);
    rmdir(dir);
    unsetenv(ENV_SOCKET);
    if (g_failures != 0) {
        fprintf(stderr, "scryport_off_test: %d of %d checks failed\n", g_failures, g_checks);
        return 1;
    }
    printf("scryport_off_test: ok (%d checks)\n", g_checks);
    return 0;
}

#else /* !SCRYPORT_TEST_DISABLED */

/* ==== the fake supervisor ======================================================================= */

typedef struct Rig {
    char dir[160];
    char path[200];
    int lfd; /* the listening socket */
    int cfd; /* the accepted connection: the adapter's peer */
    char *in; /* bytes received from the adapter and not yet taken as a line */
    size_t in_len, in_cap;
    int eof; /* the adapter closed the connection */
    char *line; /* the last line taken */
    int next_id;
} Rig;

static int in_reserve(Rig *r, size_t extra)
{
    if (r->in_len + extra > r->in_cap) {
        size_t cap = r->in_cap != 0 ? r->in_cap : 4096;
        char *p;
        while (cap < r->in_len + extra) {
            cap *= 2;
        }
        p = realloc(r->in, cap);
        if (p == NULL) {
            return 0;
        }
        r->in = p;
        r->in_cap = cap;
    }
    return 1;
}

/* Reads what the adapter has sent so far. */
static void drain(Rig *r)
{
    if (r->cfd == -1) {
        return;
    }
    for (;;) {
        ssize_t n;
        if (!in_reserve(r, 65536)) {
            return;
        }
        n = recv(r->cfd, r->in + r->in_len, 65536, 0);
        if (n > 0) {
            r->in_len += (size_t)n;
            continue;
        }
        if (n == 0 || errno == ECONNRESET) {
            r->eof = 1;
        }
        return;
    }
}

static void step(Rig *r)
{
    scryport_poll();
    drain(r);
}

/* Takes the first complete line (without its line feed) into r->line. */
static int pop_line(Rig *r)
{
    char *nl = r->in_len > 0 ? memchr(r->in, '\n', r->in_len) : NULL;
    size_t n;

    if (nl == NULL) {
        return 0;
    }
    n = (size_t)(nl - r->in);
    free(r->line);
    r->line = malloc(n + 1);
    if (r->line == NULL) {
        return 0;
    }
    memcpy(r->line, r->in, n);
    r->line[n] = '\0';
    memmove(r->in, nl + 1, r->in_len - n - 1);
    r->in_len -= n + 1;
    return 1;
}

static int lines_waiting(const Rig *r)
{
    size_t i;
    int n = 0;
    for (i = 0; i < r->in_len; i++) {
        if (r->in[i] == '\n') {
            n++;
        }
    }
    return n;
}

/* Polls until a line has arrived (a big response takes many polls). */
static int wait_line(Rig *r, int max_polls)
{
    int i;
    for (i = 0; i <= max_polls; i++) {
        if (pop_line(r)) {
            return 1;
        }
        if (r->eof) {
            return 0;
        }
        step(r);
    }
    return 0;
}

/* Writes all of data. When the socket is full the adapter is polled, so it reads and answers. */
static int send_raw(Rig *r, const char *data, size_t n)
{
    size_t off = 0;
    long spins = 0;

    while (off < n) {
        ssize_t w = send(r->cfd, data + off, n - off, MSG_NOSIGNAL);
        if (w > 0) {
            off += (size_t)w;
            continue;
        }
        if (w < 0 && errno == EINTR) {
            continue;
        }
        if (w < 0 && (errno == EAGAIN || errno == EWOULDBLOCK)) {
            step(r);
            if (++spins > 2000000) {
                return 0;
            }
            continue;
        }
        return 0; /* the adapter closed the connection */
    }
    return 1;
}

static void send_line(Rig *r, const char *text)
{
    CHECK(send_raw(r, text, strlen(text)));
    CHECK(send_raw(r, "\n", 1));
}

#define SEND_LIT(r, lit) send_raw((r), (lit), sizeof(lit) - 1)
#define RAW(w, lit) scryport_json_raw((w), (lit), sizeof(lit) - 1)

/* Accepts the adapter's connection (a non-blocking connect to a listening socket completes at once). */
static int accept_adapter(Rig *r)
{
    int i;
    for (i = 0; i < 200; i++) {
        int fd = accept(r->lfd, NULL, NULL);
        if (fd != -1) {
            fcntl(fd, F_SETFL, O_NONBLOCK);
            return fd;
        }
        sleep_ms(1);
    }
    return -1;
}

/* Creates the directory and the listening socket; the adapter is not started. */
static int rig_listen(Rig *r)
{
    struct sockaddr_un addr;
    const char *tmp = getenv("TMPDIR");

    memset(r, 0, sizeof *r);
    r->lfd = r->cfd = -1;
    snprintf(r->dir, sizeof r->dir, "%s/scryport-test-XXXXXX", tmp != NULL && tmp[0] != '\0' ? tmp : "/tmp");
    if (mkdtemp(r->dir) == NULL) {
        perror("mkdtemp");
        return 0;
    }
    snprintf(r->path, sizeof r->path, "%s/d.sock", r->dir);
    memset(&addr, 0, sizeof addr);
    addr.sun_family = AF_UNIX;
    if (strlen(r->path) >= sizeof addr.sun_path) {
        fprintf(stderr, "the temporary path is too long for a socket: %s\n", r->path);
        return 0;
    }
    memcpy(addr.sun_path, r->path, strlen(r->path));
    r->lfd = socket(AF_UNIX, SOCK_STREAM, 0);
    if (r->lfd == -1 || bind(r->lfd, (struct sockaddr *)&addr, sizeof addr) != 0 ||
        listen(r->lfd, 4) != 0) {
        perror("listen");
        return 0;
    }
    fcntl(r->lfd, F_SETFL, O_NONBLOCK);
    return 1;
}

static int rig_start(Rig *r, const scryport_config *config)
{
    if (!rig_listen(r)) {
        return 0;
    }
    setenv(ENV_SOCKET, r->path, 1);
    scryport_init(config);
    r->cfd = accept_adapter(r);
    if (r->cfd == -1) {
        fprintf(stderr, "the adapter did not connect to %s\n", r->path);
        return 0;
    }
    return 1;
}

static void rig_stop(Rig *r)
{
    scryport_shutdown();
    if (r->cfd != -1) {
        close(r->cfd);
    }
    if (r->lfd != -1) {
        close(r->lfd);
    }
    if (r->path[0] != '\0') {
        unlink(r->path);
    }
    if (r->dir[0] != '\0') {
        rmdir(r->dir);
    }
    free(r->in);
    free(r->line);
    unsetenv(ENV_SOCKET);
    memset(r, 0, sizeof *r);
    r->lfd = r->cfd = -1;
}

/* One request, one poll, one response line (checked to carry the id). */
static const char *call(Rig *r, const char *method, const char *params)
{
    char prefix[64];
    size_t cap = strlen(method) + (params != NULL ? strlen(params) : 0) + 160;
    char *req = malloc(cap);

    r->next_id++;
    if (req == NULL) {
        return "";
    }
    snprintf(req, cap, "{\"jsonrpc\":\"2.0\",\"id\":%d,\"method\":\"%s\"%s%s}", r->next_id, method,
             params != NULL ? ",\"params\":" : "", params != NULL ? params : "");
    send_line(r, req);
    free(req);
    step(r);
    if (!pop_line(r)) {
        fail_at(__LINE__, "no response line arrived");
        return "";
    }
    snprintf(prefix, sizeof prefix, "{\"jsonrpc\":\"2.0\",\"id\":%d,", r->next_id);
    CHECK(strncmp(r->line, prefix, strlen(prefix)) == 0);
    CHECK(lines_waiting(r) == 0);
    return r->line;
}

/* The line a raw request line produces. */
static const char *request(Rig *r, const char *text)
{
    send_line(r, text);
    step(r);
    if (!pop_line(r)) {
        fail_at(__LINE__, "no response line arrived");
        return "";
    }
    return r->line;
}

static int count_of(const char *s, const char *part)
{
    int n = 0;
    size_t len = strlen(part);
    const char *p = s;
    while ((p = strstr(p, part)) != NULL) {
        n++;
        p += len;
    }
    return n;
}

/* "a,b,c": the ids of the nodes of a Scene.getTree response, in order. */
static const char *ids_of(const char *resp)
{
    static char out[8192];
    const char *p = resp;
    size_t n = 0;

    out[0] = '\0';
    while ((p = strstr(p, "{\"id\":\"")) != NULL) {
        const char *end;
        p += 7;
        end = strchr(p, '"');
        if (end == NULL) {
            break;
        }
        if (n > 0 && n < sizeof out - 1) {
            out[n++] = ',';
        }
        while (p < end && n < sizeof out - 1) {
            out[n++] = *p++;
        }
        out[n] = '\0';
    }
    return out;
}

static void check_error(int line, const char *resp, int code, const char *message)
{
    char want[300];
    snprintf(want, sizeof want, "\"error\":{\"code\":%d,\"message\":\"%s\"}", code, message);
    check_has(line, resp, want);
}

#define CHECK_ERROR(resp, code, message) check_error(__LINE__, (resp), (code), (message))

/* ==== the application under test ================================================================ */

enum {
    ST_OK,
    ST_KEY_OUTSIDE,
    ST_VALUE_NO_KEY,
    ST_KEY_KEY,
    ST_MISMATCH_ARRAY,
    ST_MISMATCH_OBJECT,
    ST_SECOND_TOP,
    ST_NAN,
    ST_INFINITY,
    ST_RAW_SYNTAX,
    ST_RAW_UTF8,
    ST_RAW_TRAILING,
    ST_RAW_EMPTY,
    ST_RAW_TOO_DEEP,
    ST_RAW_DEEP_OK,
    ST_TOO_DEEP,
    ST_UNCLOSED,
    ST_DANGLING_KEY,
    ST_KEY_AT_END,
    ST_NOT_OBJECT_INT,
    ST_NOT_OBJECT_ARRAY,
    ST_NOTHING,
    ST_RETURNS_ERROR,
    ST_AFTER_FAILURE,
    ST_DEEP_OK,
    ST_RAW_OK,
    ST_RAW_TOP,
    ST_UTF8,
    ST_CONTROL,
    ST_NUMBERS,
    ST_BIG,
    ST_REENTRANT,
    ST_NULL_STRING,
    ST_RAW_TEXT
};

enum { MT_OK, MT_VALUE_NO_KEY, MT_CLOSE_EXTRA, MT_UNCLOSED, MT_KEY_KEY, MT_RETURNS_ERROR, MT_NESTED, MT_NAN, MT_RAW_TEXT };

enum { PR_OK, PR_NOT_OBJECT, PR_UNCLOSED, PR_TWO, PR_NOTHING, PR_KEY_OUTSIDE, PR_NO_KEY, PR_ARRAY, PR_RAW_TEXT };

static int g_state_mode;
static int g_metrics_mode;
static int g_props_mode;
static const char *g_selected; /* NULL: null */
static char *g_big;
static const char *g_raw_text; /* the text of the ST_RAW_TEXT, MT_RAW_TEXT and PR_RAW_TEXT modes */
static size_t g_raw_len;
static int g_state_calls, g_scene_calls, g_metrics_calls;
static int g_node_calls, g_props_calls, g_stop;

static void write_nested_arrays(scryport_json *w, int n)
{
    int i;
    for (i = 0; i < n; i++) {
        scryport_json_array_begin(w);
    }
    for (i = 0; i < n; i++) {
        scryport_json_array_end(w);
    }
}

static int state_cb(scryport_json *w, void *user)
{
    (void)user;
    g_state_calls++;
    switch (g_state_mode) {
    case ST_OK:
        scryport_json_object_begin(w);
        scryport_json_key(w, "camera");
        scryport_json_object_begin(w);
        scryport_json_key(w, "yaw");
        scryport_json_double(w, 0.5);
        scryport_json_key(w, "pitch");
        scryport_json_double(w, 0.25);
        scryport_json_key(w, "distance");
        scryport_json_double(w, 10);
        scryport_json_object_end(w);
        scryport_json_key(w, "selected");
        scryport_json_string(w, g_selected);
        scryport_json_object_end(w);
        return 0;
    case ST_KEY_OUTSIDE:
        scryport_json_key(w, "a");
        scryport_json_object_begin(w);
        scryport_json_object_end(w);
        return 0;
    case ST_VALUE_NO_KEY:
        scryport_json_object_begin(w);
        scryport_json_int(w, 1);
        scryport_json_object_end(w);
        return 0;
    case ST_KEY_KEY:
        scryport_json_object_begin(w);
        scryport_json_key(w, "a");
        scryport_json_key(w, "b");
        scryport_json_int(w, 1);
        scryport_json_object_end(w);
        return 0;
    case ST_MISMATCH_ARRAY:
        scryport_json_object_begin(w);
        scryport_json_array_end(w);
        scryport_json_object_end(w);
        return 0;
    case ST_MISMATCH_OBJECT:
        scryport_json_object_begin(w);
        scryport_json_key(w, "a");
        scryport_json_array_begin(w);
        scryport_json_object_end(w);
        scryport_json_array_end(w);
        scryport_json_object_end(w);
        return 0;
    case ST_SECOND_TOP:
        scryport_json_object_begin(w);
        scryport_json_object_end(w);
        scryport_json_object_begin(w);
        scryport_json_object_end(w);
        return 0;
    case ST_NAN:
        scryport_json_object_begin(w);
        scryport_json_key(w, "a");
        scryport_json_double(w, NAN);
        scryport_json_object_end(w);
        return 0;
    case ST_INFINITY:
        scryport_json_object_begin(w);
        scryport_json_key(w, "a");
        scryport_json_double(w, -INFINITY);
        scryport_json_object_end(w);
        return 0;
    case ST_RAW_SYNTAX:
        scryport_json_object_begin(w);
        scryport_json_key(w, "a");
        RAW(w, "{\"a\":}");
        scryport_json_object_end(w);
        return 0;
    case ST_RAW_UTF8:
        scryport_json_object_begin(w);
        scryport_json_key(w, "a");
        RAW(w, "\"bad \xff byte\"");
        scryport_json_object_end(w);
        return 0;
    case ST_RAW_TRAILING:
        scryport_json_object_begin(w);
        scryport_json_key(w, "a");
        RAW(w, "1 2");
        scryport_json_object_end(w);
        return 0;
    case ST_RAW_TEXT:
        scryport_json_object_begin(w);
        scryport_json_key(w, "x");
        scryport_json_raw(w, g_raw_text, g_raw_len);
        scryport_json_object_end(w);
        return 0;
    case ST_RAW_EMPTY:
        scryport_json_object_begin(w);
        scryport_json_key(w, "a");
        RAW(w, "");
        scryport_json_object_end(w);
        return 0;
    case ST_RAW_TOO_DEEP:
    case ST_RAW_DEEP_OK: {
        /* the open object is 1 level; 63 levels of raw arrays still fit, 64 do not */
        char deep[160];
        int levels = g_state_mode == ST_RAW_DEEP_OK ? 63 : 64;
        int i;
        for (i = 0; i < levels; i++) {
            deep[i] = '[';
            deep[levels + 1 + i] = ']';
        }
        deep[levels] = '1';
        deep[2 * levels + 1] = '\0';
        scryport_json_object_begin(w);
        scryport_json_key(w, "a");
        scryport_json_raw(w, deep, strlen(deep));
        scryport_json_object_end(w);
        return 0;
    }
    case ST_TOO_DEEP:
        scryport_json_object_begin(w);
        write_nested_arrays(w, 64);
        return 0;
    case ST_UNCLOSED:
        scryport_json_object_begin(w);
        scryport_json_key(w, "a");
        scryport_json_array_begin(w);
        return 0;
    case ST_DANGLING_KEY:
        scryport_json_object_begin(w);
        scryport_json_key(w, "a");
        scryport_json_object_end(w);
        return 0;
    case ST_KEY_AT_END:
        scryport_json_object_begin(w);
        scryport_json_key(w, "a");
        return 0;
    case ST_NOT_OBJECT_INT:
        scryport_json_int(w, 5);
        return 0;
    case ST_NOT_OBJECT_ARRAY:
        scryport_json_array_begin(w);
        scryport_json_array_end(w);
        return 0;
    case ST_NOTHING:
        return 0;
    case ST_RETURNS_ERROR:
        scryport_json_object_begin(w);
        scryport_json_object_end(w);
        return 3;
    case ST_AFTER_FAILURE:
        scryport_json_object_begin(w);
        scryport_json_key(w, "a");
        scryport_json_key(w, "b"); /* fails here */
        scryport_json_int(w, 1);
        scryport_json_object_end(w);
        scryport_json_string(w, "ignored");
        scryport_json_raw(w, "1", 1);
        scryport_json_double(w, 1.0);
        return 0;
    case ST_DEEP_OK:
        scryport_json_object_begin(w);
        scryport_json_key(w, "a");
        write_nested_arrays(w, 63); /* 64 levels with the object: the limit */
        scryport_json_object_end(w);
        return 0;
    case ST_RAW_OK:
        scryport_json_object_begin(w);
        scryport_json_key(w, "a");
        RAW(w, " {\n \"x\" : [1, 2.50, \"a b\\n\" ] ,\r\n\t\"y\":null }\n");
        scryport_json_key(w, "b");
        RAW(w, "\"\\u00e9 \\\" \xc3\xa9 \" ");
        scryport_json_key(w, "c");
        RAW(w, "-1.5e3");
        scryport_json_key(w, "d");
        RAW(w, "[ ]");
        scryport_json_object_end(w);
        return 0;
    case ST_RAW_TOP:
        RAW(w, "\n {\"k\" : 1}\n");
        return 0;
    case ST_UTF8:
        scryport_json_object_begin(w);
        scryport_json_key(w, "k\xff");
        scryport_json_string(w, "bad \xff\xfe ok \xc3\xa9 "
                                "\xed\xa0\x80 \xf0\x9f\x98\x80 \xc0\xaf");
        scryport_json_object_end(w);
        return 0;
    case ST_CONTROL:
        scryport_json_object_begin(w);
        scryport_json_key(w, "s");
        scryport_json_string(w, "\x01\x7f\"\\\n\r\t\b/");
        scryport_json_object_end(w);
        return 0;
    case ST_NUMBERS:
        scryport_json_object_begin(w);
        scryport_json_key(w, "a");
        scryport_json_double(w, 1.5);
        scryport_json_key(w, "b");
        scryport_json_double(w, -0.25);
        scryport_json_key(w, "c");
        scryport_json_double(w, 0.1);
        scryport_json_key(w, "d");
        scryport_json_double(w, 1e22);
        scryport_json_key(w, "e");
        scryport_json_double(w, 100);
        scryport_json_key(w, "f");
        scryport_json_int(w, INT64_MIN);
        scryport_json_key(w, "g");
        scryport_json_uint(w, UINT64_MAX);
        scryport_json_key(w, "h");
        scryport_json_bool(w, 7);
        scryport_json_key(w, "i");
        scryport_json_bool(w, 0);
        scryport_json_key(w, "j");
        scryport_json_null(w);
        scryport_json_object_end(w);
        return 0;
    case ST_BIG:
        scryport_json_object_begin(w);
        scryport_json_key(w, "s");
        scryport_json_string(w, g_big);
        scryport_json_object_end(w);
        return 0;
    case ST_REENTRANT:
        scryport_poll();
        scryport_shutdown();
        scryport_init(NULL);
        scryport_json_object_begin(w);
        scryport_json_object_end(w);
        return 0;
    case ST_NULL_STRING:
        scryport_json_object_begin(w);
        scryport_json_key(w, "s");
        scryport_json_string(w, NULL);
        scryport_json_object_end(w);
        return 0;
    default:
        return 1;
    }
}

static int metrics_cb(scryport_json *extra, void *user)
{
    (void)user;
    g_metrics_calls++;
    switch (g_metrics_mode) {
    case MT_OK:
        scryport_json_key(extra, "draw_calls");
        scryport_json_int(extra, 42);
        scryport_json_key(extra, "name");
        scryport_json_string(extra, "x");
        return 0;
    case MT_VALUE_NO_KEY:
        scryport_json_int(extra, 1);
        return 0;
    case MT_CLOSE_EXTRA:
        scryport_json_key(extra, "a");
        scryport_json_int(extra, 1);
        scryport_json_object_end(extra);
        return 0;
    case MT_UNCLOSED:
        scryport_json_key(extra, "a");
        scryport_json_array_begin(extra);
        return 0;
    case MT_KEY_KEY:
        scryport_json_key(extra, "a");
        scryport_json_key(extra, "b");
        return 0;
    case MT_RETURNS_ERROR:
        return 2;
    case MT_NESTED:
        scryport_json_key(extra, "a");
        scryport_json_object_begin(extra);
        scryport_json_key(extra, "b");
        scryport_json_array_begin(extra);
        scryport_json_double(extra, 1.25);
        scryport_json_array_end(extra);
        scryport_json_object_end(extra);
        scryport_json_key(extra, "c");
        RAW(extra, "[true, false]");
        return 0;
    case MT_NAN:
        scryport_json_key(extra, "a");
        scryport_json_double(extra, NAN);
        return 0;
    case MT_RAW_TEXT:
        scryport_json_key(extra, "x");
        scryport_json_raw(extra, g_raw_text, g_raw_len);
        return 0;
    default:
        return 1;
    }
}

/* Writes the props of the node emitted last, if it is part of the result. */
static void write_props(scryport_scene *s, int index)
{
    scryport_json *p = scryport_node_props(s);

    if (p == NULL) {
        return;
    }
    g_props_calls++;
    switch (g_props_mode) {
    case PR_OK:
        scryport_json_object_begin(p);
        scryport_json_key(p, "index");
        scryport_json_int(p, index);
        scryport_json_object_end(p);
        break;
    case PR_NOT_OBJECT:
        scryport_json_int(p, index);
        break;
    case PR_UNCLOSED:
        scryport_json_object_begin(p);
        scryport_json_key(p, "index");
        scryport_json_int(p, index);
        break;
    case PR_TWO:
        scryport_json_object_begin(p);
        scryport_json_object_end(p);
        scryport_json_object_begin(p);
        scryport_json_object_end(p);
        break;
    case PR_NOTHING:
        break;
    case PR_KEY_OUTSIDE:
        scryport_json_key(p, "index");
        break;
    case PR_NO_KEY:
        scryport_json_object_begin(p);
        scryport_json_int(p, index);
        scryport_json_object_end(p);
        break;
    case PR_ARRAY:
        scryport_json_array_begin(p);
        scryport_json_array_end(p);
        break;
    case PR_RAW_TEXT:
        scryport_json_object_begin(p);
        scryport_json_key(p, "x");
        scryport_json_raw(p, g_raw_text, g_raw_len);
        scryport_json_object_end(p);
        break;
    default:
        break;
    }
}

/* An application that stops once the request is answered (`scryport_node` returned 0). */
static int emit(scryport_scene *s, int index, const char *id, const char *type, const char *label)
{
    scryport_rect bounds = {1, 2, 3, 4};
    int more;

    if (g_stop) {
        return 0;
    }
    g_node_calls++;
    more = scryport_node(s, id, type, label, 1, &bounds, -1);
    write_props(s, index);
    if (!more) {
        g_stop = 1;
    }
    return more;
}

/* window > (a > (a1, a2), b > b1), written the way an application would with skip_children. */
static void sample_scene(scryport_scene *s, void *user)
{
    (void)user;
    g_scene_calls++;
    g_node_calls = 0;
    g_props_calls = 0;
    g_stop = 0;
    emit(s, 0, "window", "window", "Win");
    if (scryport_skip_children(s)) {
        return;
    }
    scryport_begin_children(s);
    emit(s, 1, "a", "item", "alpha");
    if (!scryport_skip_children(s)) {
        scryport_begin_children(s);
        emit(s, 2, "a1", "leaf", "alpha one");
        emit(s, 3, "a2", "leaf", "beta");
        scryport_end_children(s);
    }
    emit(s, 4, "b", "item", "bravo");
    if (!scryport_skip_children(s)) {
        scryport_begin_children(s);
        emit(s, 5, "b1", "leaf", "alpha b1");
        scryport_end_children(s);
    }
    scryport_end_children(s);
}

/* An endless row of top-level nodes; stops when `scryport_node` says the request is answered. */
static void row_scene(scryport_scene *s, void *user)
{
    int i;
    (void)user;
    g_node_calls = 0;
    for (i = 0; i < 100000; i++) {
        g_node_calls++;
        if (!scryport_node(s, "n", "item", "x", 1, NULL, 0)) {
            break;
        }
    }
}

static void tricky_scene(scryport_scene *s, void *user)
{
    scryport_json *p;
    char id[8];
    (void)user;
    /* The application's strings are copied, so a buffer that is reused is fine. */
    memcpy(id, "t\"1", 4);
    scryport_node(s, id, "x\\y", "label \xc3\xa9\xe3\x81\x82 \xfe", 0, NULL, -1);
    memcpy(id, "zzz", 4);
    p = scryport_node_props(s);
    if (p != NULL) {
        scryport_json_object_begin(p);
        scryport_json_key(p, "index");
        scryport_json_int(p, 7);
        scryport_json_key(p, "note");
        scryport_json_string(p, "he said \"hi\"\n\ttab \x01 \xff end");
        scryport_json_object_end(p);
    }
}

/* A scene whose parents' ids live in a buffer that the application overwrites. */
static void reused_id_scene(scryport_scene *s, void *user)
{
    char id[16];
    (void)user;
    strcpy(id, "parent");
    scryport_node(s, id, "p", NULL, 1, NULL, -1);
    scryport_begin_children(s);
    strcpy(id, "child1");
    scryport_node(s, id, "c", NULL, 1, NULL, -1);
    strcpy(id, "child2");
    scryport_node(s, id, "c", NULL, 1, NULL, -1);
    scryport_end_children(s);
}

static void count_scene(scryport_scene *s, void *user)
{
    (void)s;
    (void)user;
    g_scene_calls++;
}

static scryport_config full_config(void)
{
    scryport_config c;
    memset(&c, 0, sizeof c);
    c.app_name = "demo";
    c.app_version = "1.2.3";
    c.state = state_cb;
    c.scene = sample_scene;
    c.metrics = metrics_cb;
    return c;
}

static void reset_app(void)
{
    g_state_mode = ST_OK;
    g_metrics_mode = MT_OK;
    g_props_mode = PR_OK;
    g_selected = NULL;
    g_state_calls = g_scene_calls = g_metrics_calls = 0;
    g_node_calls = g_props_calls = g_stop = 0;
}

/* The adapter's end of the connection: the socket whose peer is the listening path. */
static int find_adapter_fd(const Rig *r)
{
    DIR *d = opendir("/proc/self/fd");
    struct dirent *e;
    int found = -1;

    if (d == NULL) {
        return -2;
    }
    while ((e = readdir(d)) != NULL) {
        struct sockaddr_un a;
        socklen_t len = sizeof a;
        int fd;

        if (e->d_name[0] == '.') {
            continue;
        }
        fd = atoi(e->d_name);
        if (fd == dirfd(d) || fd == r->cfd || fd == r->lfd) {
            continue;
        }
        memset(&a, 0, sizeof a);
        if (getpeername(fd, (struct sockaddr *)&a, &len) == 0 && a.sun_family == AF_UNIX &&
            strcmp(a.sun_path, r->path) == 0) {
            found = fd;
        }
    }
    closedir(d);
    return found;
}

/* ==== the tests ================================================================================= */

static void test_handshake_lists_the_implemented_methods(void)
{
    Rig r;
    scryport_config bare;
    const char *line;
    static const char *const hidden[] = {"Runtime.getState", "Scene.getTree", "Scene.getNode", "Scene.nope"};
    unsigned i;

    reset_app();
    {
        scryport_config c = full_config();
        REQUIRE(rig_start(&r, &c));
    }
    line = call(&r, "Application.getInfo", "{\"protocol\":1,\"session\":\"t\"}");
    CHECK_STR(line,
              "{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"protocol\":1,\"adapter\":{\"name\":\"scryport-c\","
              "\"version\":\"0.1.0\"},\"app\":{\"name\":\"demo\",\"version\":\"1.2.3\"},\"methods\":["
              "\"Application.getInfo\",\"Runtime.getState\",\"Scene.getTree\",\"Scene.getNode\","
              "\"Renderer.getMetrics\",\"Renderer.waitFrames\"]}}");
    CHECK(strstr(line, "\"frame\"") == NULL);
    CHECK_INT(g_state_calls + g_scene_calls + g_metrics_calls, 0);
    rig_stop(&r);

    /* Without state and scene only the methods the adapter implements itself are offered. */
    memset(&bare, 0, sizeof bare);
    bare.app_name = "bare";
    REQUIRE(rig_start(&r, &bare));
    line = call(&r, "Application.getInfo", NULL);
    CHECK_STR(line,
              "{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"protocol\":1,\"adapter\":{\"name\":\"scryport-c\","
              "\"version\":\"0.1.0\"},\"app\":{\"name\":\"bare\",\"version\":\"\"},\"methods\":["
              "\"Application.getInfo\",\"Renderer.getMetrics\",\"Renderer.waitFrames\"]}}");
    for (i = 0; i < sizeof hidden / sizeof hidden[0]; i++) {
        char msg[80];
        g_case = (int)i;
        snprintf(msg, sizeof msg, "method not found: %s", hidden[i]);
        CHECK_ERROR(call(&r, hidden[i], NULL), -32601, msg);
    }
    g_case = 0;
    line = call(&r, "Renderer.getMetrics", NULL);
    CHECK_HAS(line, "\"extra\":{}}}");
    rig_stop(&r);

    /* The strings of the config are copied. */
    {
        char name[16];
        scryport_config c;
        strcpy(name, "copied");
        memset(&c, 0, sizeof c);
        c.app_name = name;
        REQUIRE(rig_start(&r, &c));
        strcpy(name, "XXXXXX");
        CHECK_HAS(call(&r, "Application.getInfo", NULL), "\"app\":{\"name\":\"copied\",\"version\":\"\"}");
        rig_stop(&r);
    }
}

static void test_tree_without_filters_is_preorder_with_parents(void)
{
    Rig r;
    const char *line;
    scryport_config c = full_config();

    reset_app();
    REQUIRE(rig_start(&r, &c));
    line = call(&r, "Scene.getTree", NULL);
    CHECK_STR(ids_of(line), "window,a,a1,a2,b,b1");
    CHECK_HAS(line, "\"truncated\":false}}");
    CHECK_HAS(line, "\"result\":{\"frame\":1,\"nodes\":[");
    CHECK_HAS(line,
              "{\"id\":\"window\",\"type\":\"window\",\"parent\":null,\"label\":\"Win\",\"visible\":true,"
              "\"bounds\":{\"x\":1,\"y\":2,\"width\":3,\"height\":4},\"props\":{\"index\":0}}");
    CHECK_HAS(line, "{\"id\":\"a2\",\"type\":\"leaf\",\"parent\":\"a\",\"label\":\"beta\"");
    CHECK_HAS(line, "\"props\":{\"index\":3}");
    CHECK_INT(count_of(line, "child_count"), 0);
    CHECK_INT(g_props_calls, 6);
    rig_stop(&r);
}

static void test_tree_depth_without_root_counts_top_level_as_one(void)
{
    Rig r;
    const char *line;
    scryport_config c = full_config();

    reset_app();
    REQUIRE(rig_start(&r, &c));
    line = call(&r, "Scene.getTree", "{\"depth\":1}");
    CHECK_STR(ids_of(line), "window");
    CHECK_HAS(line, "\"child_count\":2,\"props\"");

    line = call(&r, "Scene.getTree", "{\"depth\":2}");
    CHECK_STR(ids_of(line), "window,a,b");
    CHECK_INT(count_of(line, "child_count"), 2);
    CHECK_HAS(line, "\"id\":\"a\",\"type\":\"item\",\"parent\":\"window\",\"label\":\"alpha\",\"visible\":true,"
                    "\"bounds\":{\"x\":1,\"y\":2,\"width\":3,\"height\":4},\"child_count\":2,");
    CHECK_HAS(line, "\"id\":\"b\",\"type\":\"item\",\"parent\":\"window\",\"label\":\"bravo\",\"visible\":true,"
                    "\"bounds\":{\"x\":1,\"y\":2,\"width\":3,\"height\":4},\"child_count\":1,");

    line = call(&r, "Scene.getTree", "{\"depth\":3}");
    CHECK_STR(ids_of(line), "window,a,a1,a2,b,b1");
    CHECK_INT(count_of(line, "child_count"), 0);
    rig_stop(&r);
}

static void test_tree_root_is_included_at_depth_zero(void)
{
    Rig r;
    const char *line;
    scryport_config c = full_config();

    reset_app();
    REQUIRE(rig_start(&r, &c));
    line = call(&r, "Scene.getTree", "{\"root\":\"a\"}");
    CHECK_STR(ids_of(line), "a,a1,a2");
    CHECK_HAS(line, "{\"id\":\"a\",\"type\":\"item\",\"parent\":\"window\""); /* the original parent */

    line = call(&r, "Scene.getTree", "{\"root\":\"window\",\"depth\":1}");
    CHECK_STR(ids_of(line), "window,a,b");
    CHECK_INT(count_of(line, "child_count"), 2); /* a and b; the root itself has none */

    /* A leaf root with a depth: nothing was cut off, so there is no child_count. */
    line = call(&r, "Scene.getTree", "{\"root\":\"a1\",\"depth\":1}");
    CHECK_STR(ids_of(line), "a1");
    CHECK_INT(count_of(line, "child_count"), 0);

    CHECK_STR(ids_of(call(&r, "Scene.getTree", "{\"root\":\"b\"}")), "b,b1");
    rig_stop(&r);
}

static void test_tree_filters_do_not_prune_and_keep_original_parents(void)
{
    Rig r;
    const char *line;
    scryport_config c = full_config();

    reset_app();
    REQUIRE(rig_start(&r, &c));
    line = call(&r, "Scene.getTree", "{\"type\":\"leaf\"}");
    CHECK_STR(ids_of(line), "a1,a2,b1");
    CHECK_HAS(line, "{\"id\":\"b1\",\"type\":\"leaf\",\"parent\":\"b\""); /* b itself is not in the result */

    CHECK_STR(ids_of(call(&r, "Scene.getTree", "{\"label\":\"alpha\"}")), "a,a1,b1");
    CHECK_STR(ids_of(call(&r, "Scene.getTree", "{\"label\":\"Alpha\"}")), ""); /* case-sensitive */
    CHECK_STR(ids_of(call(&r, "Scene.getTree", "{\"label\":\"alpha\",\"type\":\"leaf\"}")), "a1,b1");
    CHECK_STR(ids_of(call(&r, "Scene.getTree", "{\"root\":\"a\",\"type\":\"item\"}")), "a");
    CHECK_STR(ids_of(call(&r, "Scene.getTree", "{\"label\":\"\"}")), "window,a,a1,a2,b,b1");

    /* The depth limit applies below a filtered-out node too, and a filtered-out node at the limit
     * gets no child_count because it is not returned. */
    line = call(&r, "Scene.getTree", "{\"depth\":2,\"type\":\"item\"}");
    CHECK_STR(ids_of(line), "a,b");
    CHECK_HAS(line, "\"child_count\":2");
    CHECK_STR(ids_of(call(&r, "Scene.getTree", "{\"depth\":1,\"type\":\"item\"}")), "");
    rig_stop(&r);
}

static void test_tree_limit_truncates_after_filtering(void)
{
    static const struct {
        const char *params;
        const char *ids;
        int truncated;
    } cases[] = {
        {"{\"limit\":2}", "window,a", 1},
        {"{\"limit\":6}", "window,a,a1,a2,b,b1", 0}, /* no further node existed */
        {"{\"limit\":5}", "window,a,a1,a2,b", 1},
        {"{\"type\":\"leaf\",\"limit\":3}", "a1,a2,b1", 0},
        {"{\"type\":\"leaf\",\"limit\":2}", "a1,a2", 1},
        {"{\"depth\":2,\"limit\":1}", "window", 1},
    };
    Rig r;
    scryport_config c = full_config();
    unsigned i;

    reset_app();
    REQUIRE(rig_start(&r, &c));
    for (i = 0; i < sizeof cases / sizeof cases[0]; i++) {
        const char *line = call(&r, "Scene.getTree", cases[i].params);
        g_case = (int)i;
        CHECK_STR(ids_of(line), cases[i].ids);
        CHECK_HAS(line, cases[i].truncated ? "\"truncated\":true}}" : "\"truncated\":false}}");
    }
    g_case = 0;
    rig_stop(&r);
}

static void test_tree_param_errors(void)
{
    static const char *const bad[] = {
        "{\"depth\":0}",
        "{\"limit\":0}",
        "{\"limit\":\"x\"}",
        "{\"depth\":1.5}",
        "{\"depth\":2.0}",
        "{\"depth\":1e2}",
        "{\"depth\":-1}",
        "{\"limit\":-0}",
        "{\"depth\":99999999999999999999999999999999999999999999}",
        "{\"limit\":2147483649}",
        "{\"root\":3}",
        "{\"type\":[]}",
        "{\"label\":null}",
        "{\"depth\":true}",
        "[]",
        "3",
        "\"x\"",
        "true",
    };
    Rig r;
    scryport_config c = full_config();
    unsigned i;

    reset_app();
    REQUIRE(rig_start(&r, &c));
    CHECK_ERROR(call(&r, "Scene.getTree", "{\"root\":\"nope\"}"), -32001, "no node 'nope'");
    for (i = 0; i < sizeof bad / sizeof bad[0]; i++) {
        g_case = (int)i;
        CHECK_HAS(call(&r, "Scene.getTree", bad[i]), "\"error\":{\"code\":-32602,");
    }
    g_case = 0;
    CHECK_ERROR(call(&r, "Scene.getTree", "[]"), -32602, "params must be an object");
    CHECK_ERROR(call(&r, "Scene.getTree", "{\"depth\":0}"), -32602, "'depth' must be a positive integer");
    CHECK_ERROR(call(&r, "Scene.getTree", "{\"limit\":0}"), -32602, "'limit' must be a positive integer");
    CHECK_ERROR(call(&r, "Scene.getTree", "{\"root\":3}"), -32602, "'root' must be a string");
    CHECK_ERROR(call(&r, "Scene.getTree", "{\"type\":3}"), -32602, "'type' must be a string");
    CHECK_ERROR(call(&r, "Scene.getTree", "{\"label\":3}"), -32602, "'label' must be a string");
    CHECK_STR(ids_of(call(&r, "Scene.getTree", "null")), "window,a,a1,a2,b,b1");
    CHECK_STR(ids_of(call(&r, "Scene.getTree", "{\"depth\":2147483648}")), "window,a,a1,a2,b,b1");
    CHECK_STR(ids_of(call(&r, "Scene.getTree", "{\"unknown\":[1,{\"x\":2}]}")), "window,a,a1,a2,b,b1");
    rig_stop(&r);
}

static void test_node_lookup(void)
{
    Rig r;
    const char *line;
    scryport_config c = full_config();

    reset_app();
    REQUIRE(rig_start(&r, &c));
    line = call(&r, "Scene.getNode", "{\"id\":\"a1\"}");
    CHECK_HAS(line, "\"result\":{\"frame\":1,\"node\":{\"id\":\"a1\",\"type\":\"leaf\",\"parent\":\"a\",");
    CHECK_HAS(line, "\"props\":{\"index\":2}}}}");
    CHECK_INT(count_of(line, "child_count"), 0);
    CHECK_INT(g_node_calls, 3); /* window, a, a1: the walk stops at the node */
    CHECK_INT(g_props_calls, 1); /* props for the node asked for, although node() returned 0 */

    CHECK_HAS(call(&r, "Scene.getNode", "{\"id\":\"window\"}"), "\"node\":{\"id\":\"window\",\"type\":\"window\",\"parent\":null,");
    CHECK_ERROR(call(&r, "Scene.getNode", "{\"id\":\"nope\"}"), -32001, "no node 'nope'");
    CHECK_ERROR(call(&r, "Scene.getNode", "{}"), -32602, "'id' must be a string");
    CHECK_ERROR(call(&r, "Scene.getNode", "{\"id\":3}"), -32602, "'id' must be a string");
    CHECK_ERROR(call(&r, "Scene.getNode", NULL), -32602, "'id' must be a string");
    rig_stop(&r);
}

static void test_scene_walk_is_cut_short(void)
{
    Rig r;
    scryport_config c = full_config();
    scryport_config rows;
    const char *line;

    reset_app();
    REQUIRE(rig_start(&r, &c));
    /* depth 1: window is returned (its children are only counted), a and b are counted, and the
     * grandchildren are skipped. */
    call(&r, "Scene.getTree", "{\"depth\":1}");
    CHECK_INT(g_node_calls, 3);
    /* A filtered-out node at the limit needs no children at all. */
    call(&r, "Scene.getTree", "{\"depth\":1,\"type\":\"item\"}");
    CHECK_INT(g_node_calls, 1);
    /* root: the walk ends when the subtree of the root has been left. */
    call(&r, "Scene.getTree", "{\"root\":\"a\"}");
    CHECK_INT(g_node_calls, 5); /* window, a, a1, a2 and then b ends it */
    /* limit: the walk stops at the first node that does not fit. */
    call(&r, "Scene.getTree", "{\"limit\":2}");
    CHECK_INT(g_node_calls, 3);
    rig_stop(&r);

    memset(&rows, 0, sizeof rows);
    rows.app_name = "rows";
    rows.scene = row_scene;
    REQUIRE(rig_start(&r, &rows));
    line = call(&r, "Scene.getTree", "{\"limit\":200}");
    CHECK_INT(count_of(line, "{\"id\":\"n\""), 200);
    CHECK_HAS(line, "\"truncated\":true}}");
    CHECK_INT(g_node_calls, 201);
    rig_stop(&r);
}

static void test_props_are_written_only_for_returned_nodes(void)
{
    Rig r;
    scryport_config c = full_config();

    reset_app();
    REQUIRE(rig_start(&r, &c));
    call(&r, "Scene.getTree", "{\"limit\":2}");
    CHECK_INT(g_props_calls, 2); /* the node that did not fit got NULL */
    call(&r, "Scene.getTree", "{\"type\":\"leaf\"}");
    CHECK_INT(g_props_calls, 3); /* window, a, b are filtered out */
    call(&r, "Scene.getTree", "{\"depth\":2}");
    CHECK_INT(g_props_calls, 3); /* a1, a2, b1 are too deep */
    call(&r, "Scene.getTree", "{\"root\":\"b\"}");
    CHECK_INT(g_props_calls, 2);
    call(&r, "Scene.getNode", "{\"id\":\"b1\"}");
    CHECK_INT(g_props_calls, 1);
    CHECK_HAS(call(&r, "Scene.getTree", "{\"label\":\"zzz\"}"), "\"nodes\":[]");
    CHECK_INT(g_props_calls, 0);
    rig_stop(&r);
}

static void test_props_misuse_fails_the_request(void)
{
    static const int modes[] = {PR_NOT_OBJECT, PR_UNCLOSED, PR_TWO, PR_KEY_OUTSIDE, PR_NO_KEY, PR_ARRAY};
    Rig r;
    scryport_config c = full_config();
    unsigned i;

    reset_app();
    REQUIRE(rig_start(&r, &c));
    for (i = 0; i < sizeof modes / sizeof modes[0]; i++) {
        g_case = (int)i;
        g_props_mode = modes[i];
        CHECK_ERROR(call(&r, "Scene.getTree", NULL), -32000, "the props of a scene node could not be encoded");
        CHECK_ERROR(call(&r, "Scene.getNode", "{\"id\":\"a\"}"), -32000,
                    "the props of a scene node could not be encoded");
        g_props_mode = PR_OK;
        CHECK_STR(ids_of(call(&r, "Scene.getTree", NULL)), "window,a,a1,a2,b,b1");
    }
    g_case = 0;
    /* Taking the writer and writing nothing gives a node without props. */
    g_props_mode = PR_NOTHING;
    CHECK_INT(count_of(call(&r, "Scene.getTree", NULL), "\"props\""), 0);
    g_props_mode = PR_OK;
    rig_stop(&r);
}

static void test_node_values_are_encoded_when_node_is_called(void)
{
    Rig r;
    scryport_config c;
    const char *line;

    reset_app();
    memset(&c, 0, sizeof c);
    c.app_name = "t";
    c.scene = tricky_scene;
    REQUIRE(rig_start(&r, &c));
    line = call(&r, "Scene.getTree", NULL);
    CHECK_STR(line,
              "{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"frame\":1,\"nodes\":[{\"id\":\"t\\\"1\","
              "\"type\":\"x\\\\y\",\"parent\":null,\"label\":\"label \xc3\xa9\xe3\x81\x82 \xEF\xBF\xBD\","
              "\"visible\":false,\"props\":{\"index\":7,\"note\":\"he said \\\"hi\\\"\\n\\ttab \\u0001 "
              "\xEF\xBF\xBD end\"}}],\"truncated\":false}}");
    rig_stop(&r);

    c.scene = reused_id_scene;
    REQUIRE(rig_start(&r, &c));
    line = call(&r, "Scene.getTree", NULL);
    CHECK_HAS(line, "{\"id\":\"child1\",\"type\":\"c\",\"parent\":\"parent\"");
    CHECK_HAS(line, "{\"id\":\"child2\",\"type\":\"c\",\"parent\":\"parent\"");
    /* Not a returned node: its id must still reach its children as their parent. */
    line = call(&r, "Scene.getTree", "{\"type\":\"c\"}");
    CHECK_STR(ids_of(line), "child1,child2");
    CHECK_HAS(line, "\"parent\":\"parent\"");
    rig_stop(&r);
}

/* The number after `"key":` in the response, read in the "C" locale. */
static double number_after(const char *line, const char *key)
{
    const char *p = strstr(line, key);
    return p != NULL ? strtod(p + strlen(key), NULL) : -1;
}

/* digits '.' digit digit, not followed by another digit. */
static int is_fixed2(const char *p)
{
    if (*p < '0' || *p > '9') {
        return 0;
    }
    while (*p >= '0' && *p <= '9') {
        p++;
    }
    return p[0] == '.' && p[1] >= '0' && p[1] <= '9' && p[2] >= '0' && p[2] <= '9' &&
           !(p[3] >= '0' && p[3] <= '9');
}

static void test_state_and_metrics(void)
{
    Rig r;
    scryport_config c = full_config();
    const char *line;
    double fps, last, avg, peak;

    reset_app();
    REQUIRE(rig_start(&r, &c));
    line = call(&r, "Runtime.getState", NULL);
    CHECK_STR(line,
              "{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"frame\":1,\"state\":{\"camera\":{\"yaw\":0.5,"
              "\"pitch\":0.25,\"distance\":10},\"selected\":null}}}");
    g_selected = "cube-0";
    CHECK_HAS(call(&r, "Runtime.getState", NULL), "\"selected\":\"cube-0\"}}}");
    CHECK_INT(g_state_calls, 2);

    sleep_ms(4);
    line = call(&r, "Renderer.getMetrics", NULL); /* the third poll: two intervals, both short */
    CHECK_HAS(line, "\"result\":{\"frame\":3,\"fps\":");
    CHECK_HAS(line, "\"extra\":{\"draw_calls\":42,\"name\":\"x\"}}}");
    CHECK(is_fixed2(strstr(line, "\"fps\":") + 6));
    CHECK(is_fixed2(strstr(line, "\"last\":") + 7));
    CHECK(is_fixed2(strstr(line, "\"avg\":") + 6));
    CHECK(is_fixed2(strstr(line, "\"max\":") + 6));
    fps = number_after(line, "\"fps\":");
    last = number_after(line, "\"last\":");
    avg = number_after(line, "\"avg\":");
    peak = number_after(line, "\"max\":");
    CHECK(last >= 3.5 && last < 2000);
    CHECK(peak >= last - 0.01 && peak >= avg - 0.01);
    CHECK(avg >= 1.5 && avg <= peak + 0.01);
    CHECK(fabs(fps * avg - 1000.0) < 15.0); /* fps = 1000 / avg, within the rounding of 2 decimals */
    CHECK_INT(g_metrics_calls, 1);
    rig_stop(&r);

    /* No metrics callback: extra is {}. A state-less config does not call state. */
    {
        scryport_config bare;
        memset(&bare, 0, sizeof bare);
        REQUIRE(rig_start(&r, &bare));
        CHECK_HAS(call(&r, "Renderer.getMetrics", NULL), "\"extra\":{}}}");
        rig_stop(&r);
    }

    /* Nested values and raw JSON inside extra. */
    reset_app();
    g_metrics_mode = MT_NESTED;
    REQUIRE(rig_start(&r, &c));
    CHECK_HAS(call(&r, "Renderer.getMetrics", NULL), "\"extra\":{\"a\":{\"b\":[1.25]},\"c\":[true,false]}}}");
    rig_stop(&r);
}

static void test_metrics_before_two_polls_are_zero(void)
{
    Rig r;
    scryport_config c = full_config();

    reset_app();
    REQUIRE(rig_start(&r, &c));
    CHECK_STR(call(&r, "Renderer.getMetrics", NULL),
              "{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"frame\":1,\"fps\":0.00,\"frame_time_ms\":"
              "{\"last\":0.00,\"avg\":0.00,\"max\":0.00},\"extra\":{\"draw_calls\":42,\"name\":\"x\"}}}");
    rig_stop(&r);
}

static void test_wait_frames_counts_polls_after_the_reading_poll(void)
{
    Rig r;
    scryport_config c = full_config();

    reset_app();
    REQUIRE(rig_start(&r, &c));
    call(&r, "Application.getInfo", NULL); /* frame 1 */
    send_line(&r, "{\"jsonrpc\":\"2.0\",\"id\":100,\"method\":\"Renderer.waitFrames\",\"params\":{\"count\":3}}");
    step(&r); /* frame 2 reads the request, k = 2 */
    CHECK_INT(lines_waiting(&r), 0);
    step(&r); /* 3 */
    CHECK_INT(lines_waiting(&r), 0);
    step(&r); /* 4 */
    CHECK_INT(lines_waiting(&r), 0);
    step(&r); /* 5 = k + count */
    REQUIRE(pop_line(&r));
    CHECK_STR(r.line, "{\"jsonrpc\":\"2.0\",\"id\":100,\"result\":{\"frame\":5}}");
    step(&r);
    CHECK_INT(lines_waiting(&r), 0); /* answered once */
    rig_stop(&r);
}

static void test_wait_frames_may_answer_after_later_requests(void)
{
    Rig r;
    scryport_config c = full_config();

    reset_app();
    REQUIRE(rig_start(&r, &c));
    call(&r, "Application.getInfo", NULL);
    send_line(&r, "{\"jsonrpc\":\"2.0\",\"id\":10,\"method\":\"Renderer.waitFrames\",\"params\":{\"count\":1}}");
    send_line(&r, "{\"jsonrpc\":\"2.0\",\"id\":11,\"method\":\"Runtime.getState\"}");
    step(&r);
    CHECK_INT(lines_waiting(&r), 1);
    REQUIRE(pop_line(&r));
    CHECK_HAS(r.line, "\"id\":11,");
    step(&r);
    REQUIRE(pop_line(&r));
    CHECK_STR(r.line, "{\"jsonrpc\":\"2.0\",\"id\":10,\"result\":{\"frame\":3}}");
    rig_stop(&r);
}

static void test_wait_frames_bounds(void)
{
    static const char *const bad[] = {"{\"count\":0}", "{\"count\":601}", "{\"count\":-1}", "{\"count\":1.5}",
                                      "{\"count\":\"2\"}", "{\"count\":2e0}", "{\"count\":99999999999999999999999}",
                                      "{}", "null", NULL};
    Rig r;
    scryport_config c = full_config();
    unsigned i;

    reset_app();
    REQUIRE(rig_start(&r, &c));
    for (i = 0; i < sizeof bad / sizeof bad[0]; i++) {
        g_case = (int)i;
        CHECK_ERROR(call(&r, "Renderer.waitFrames", bad[i]), -32602, "'count' must be an integer from 1 to 600");
    }
    g_case = 0;
    send_line(&r, "{\"jsonrpc\":\"2.0\",\"id\":50,\"method\":\"Renderer.waitFrames\",\"params\":{\"count\":1}}");
    send_line(&r, "{\"jsonrpc\":\"2.0\",\"id\":51,\"method\":\"Renderer.waitFrames\",\"params\":{\"count\":600}}");
    step(&r);
    CHECK_INT(lines_waiting(&r), 0);
    step(&r);
    REQUIRE(pop_line(&r));
    CHECK_HAS(r.line, "\"id\":50,");
    CHECK_INT(lines_waiting(&r), 0);
    rig_stop(&r);
}

static void test_malformed_lines_get_standard_errors(void)
{
    Rig r;
    scryport_config c = full_config();
    char deep[400];
    size_t i;

    reset_app();
    REQUIRE(rig_start(&r, &c));
    send_line(&r, "garbage");
    send_line(&r, "[]");
    send_line(&r, "{\"jsonrpc\":\"2.0\",\"id\":9}");
    send_line(&r, "");
    send_line(&r, "{\"jsonrpc\":\"2.0\",\"method\":\"Runtime.getState\"}");
    send_line(&r, "{\"jsonrpc\":\"2.0\",\"id\":[1],\"method\":\"Runtime.getState\"}");
    send_line(&r, "{\"jsonrpc\":\"1.0\",\"id\":3,\"method\":\"Runtime.getState\"}");
    send_line(&r, "{\"foo\":1}");
    send_line(&r, "{\"jsonrpc\":\"2.0\",\"id\":{},\"method\":1}");
    step(&r);
    CHECK_INT(lines_waiting(&r), 7); /* the notification gets no response */
    REQUIRE(pop_line(&r));
    CHECK_STR(r.line, "{\"jsonrpc\":\"2.0\",\"id\":null,\"error\":{\"code\":-32700,\"message\":\"parse error\"}}");
    REQUIRE(pop_line(&r));
    CHECK_STR(r.line, "{\"jsonrpc\":\"2.0\",\"id\":null,\"error\":{\"code\":-32600,\"message\":\"invalid request\"}}");
    REQUIRE(pop_line(&r));
    CHECK_STR(r.line, "{\"jsonrpc\":\"2.0\",\"id\":9,\"error\":{\"code\":-32600,\"message\":\"invalid request\"}}");
    REQUIRE(pop_line(&r));
    CHECK_STR(r.line, "{\"jsonrpc\":\"2.0\",\"id\":null,\"error\":{\"code\":-32600,\"message\":\"invalid request\"}}");
    REQUIRE(pop_line(&r));
    CHECK_STR(r.line, "{\"jsonrpc\":\"2.0\",\"id\":3,\"error\":{\"code\":-32600,\"message\":\"invalid request\"}}");
    REQUIRE(pop_line(&r));
    CHECK_STR(r.line, "{\"jsonrpc\":\"2.0\",\"id\":null,\"error\":{\"code\":-32600,\"message\":\"invalid request\"}}");
    REQUIRE(pop_line(&r));
    CHECK_STR(r.line, "{\"jsonrpc\":\"2.0\",\"id\":null,\"error\":{\"code\":-32600,\"message\":\"invalid request\"}}");

    /* ids are echoed as they came: numbers keep their text, strings are written again */
    CHECK_HAS(request(&r, "{\"jsonrpc\":\"2.0\",\"id\":\"abc\",\"method\":\"Runtime.getState\",\"extra\":1}"), "\"id\":\"abc\",\"result\"");
    CHECK_HAS(request(&r, "{\"jsonrpc\":\"2.0\",\"id\":4503599627370497,\"method\":\"Runtime.getState\"}"),
              "\"id\":4503599627370497,\"result\"");
    CHECK_HAS(request(&r, "{\"jsonrpc\":\"2.0\",\"id\":1.50,\"method\":\"Runtime.getState\"}"), "\"id\":1.50,\"result\"");
    CHECK_HAS(request(&r, "{\"jsonrpc\":\"2.0\",\"id\":-0,\"method\":\"Runtime.getState\"}"), "\"id\":-0,\"result\"");
    CHECK_HAS(request(&r, "{\"jsonrpc\":\"2.0\",\"id\":12345678901234567890123,\"method\":\"Runtime.getState\"}"),
              "\"id\":12345678901234567890123,\"result\"");
    CHECK_HAS(request(&r, "{\"jsonrpc\":\"2.0\",\"id\":\"a\\\"b\\u00e9\\n\",\"method\":\"Runtime.getState\"}"),
              "\"id\":\"a\\\"b\xc3\xa9\\n\",\"result\"");
    CHECK_HAS(request(&r, "{\"jsonrpc\":\"2.0\",\"id\":null,\"method\":\"Runtime.getState\"}"), "\"id\":null,\"result\"");
    CHECK_HAS(request(&r, " {\"id\" : 5 ,\r \"method\":\"Runtime.getState\" , \"jsonrpc\":\"2.0\" , \"params\" : null } "),
              "\"id\":5,\"result\"");
    CHECK_HAS(request(&r, "{\"jsonrpc\":\"2.0\",\"id\":6,\"method\":\"Runtime.getState\",\"x\":\"\\ud83d\\ude00\"}"),
              "\"id\":6,\"result\"");
    /* the last duplicate member wins */
    CHECK_HAS(request(&r, "{\"jsonrpc\":\"2.0\",\"id\":7,\"id\":8,\"method\":\"Runtime.getState\"}"), "\"id\":8,\"result\"");

    /* Strict JSON: each of these is a parse error with a null id. */
    {
        static const char *const bad[] = {
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"Runtime.getState\"} x",
            "{\"jsonrpc\":\"2.0\",\"id\":01,\"method\":\"Runtime.getState\"}",
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"a\xff\"}",
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"\\ud800\"}",
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"\\udc00\"}",
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"a\tb\"}",
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"\\x\"}",
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"\\u12\"}",
            "{\"jsonrpc\":\"2.0\",\"id\":1.,\"method\":\"x\"}",
            "{\"jsonrpc\":\"2.0\",\"id\":1e,\"method\":\"x\"}",
            "{\"jsonrpc\":\"2.0\",\"id\":+1,\"method\":\"x\"}",
            "{\"jsonrpc\":\"2.0\",\"id\":tru,\"method\":\"x\"}",
            "{\"jsonrpc\"",
            "{'a':1}",
            "{\"a\":1,}",
            "[1,]",
            "{\"jsonrpc\" \"2.0\"}",
            "  ",
        };
        for (i = 0; i < sizeof bad / sizeof bad[0]; i++) {
            g_case = (int)i;
            CHECK_STR(request(&r, bad[i]),
                      "{\"jsonrpc\":\"2.0\",\"id\":null,\"error\":{\"code\":-32700,\"message\":\"parse error\"}}");
        }
        g_case = 0;
    }

    /* Nesting: 64 levels are fine, the 65th is an invalid request with a null id. */
    {
        const char *head = "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"Runtime.getState\",\"params\":{\"a\":";
        const char *line;
        int levels;
        for (levels = 62; levels <= 63; levels++) {
            size_t n = strlen(head);
            memcpy(deep, head, n);
            for (i = 0; i < (size_t)levels; i++) {
                deep[n++] = '[';
            }
            for (i = 0; i < (size_t)levels; i++) {
                deep[n++] = ']';
            }
            deep[n++] = '}';
            deep[n++] = '}';
            deep[n] = '\0';
            line = request(&r, deep);
            g_case = levels;
            if (levels == 62) {
                CHECK_HAS(line, "\"id\":1,\"result\"");
            } else {
                CHECK_STR(line, "{\"jsonrpc\":\"2.0\",\"id\":null,\"error\":{\"code\":-32600,\"message\":\"invalid request\"}}");
            }
        }
        g_case = 0;
    }

    /* Methods: unknown ones, with characters that need escaping */
    CHECK_ERROR(request(&r, "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"Foo\\\"bar\\u0000\"}"), -32601,
                "method not found: Foo\\\"bar\\u0000");
    CHECK_ERROR(request(&r, "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"Runtime.getState\\u0000x\"}"), -32601,
                "method not found: Runtime.getState\\u0000x");
    CHECK_ERROR(request(&r, "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"\"}"), -32601, "method not found: ");
    CHECK_ERROR(request(&r, "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"nope\",\"params\":5}"), -32602,
                "params must be an object");
    send_line(&r, "{\"jsonrpc\":\"2.0\",\"method\":\"nope\"}"); /* a notification, even for an unknown method */
    step(&r);
    CHECK_INT(lines_waiting(&r), 0);
    rig_stop(&r);
}

static void test_lines_are_reassembled_across_reads(void)
{
    Rig r;
    scryport_config c = full_config();

    reset_app();
    REQUIRE(rig_start(&r, &c));
    CHECK(SEND_LIT(&r, "{\"jsonrpc\":\"2.0\",\"id\":5,"));
    step(&r);
    CHECK_INT(lines_waiting(&r), 0);
    CHECK(SEND_LIT(&r, "\"method\":\"Runtime.getState\"}"));
    step(&r);
    CHECK_INT(lines_waiting(&r), 0); /* no line feed yet */
    send_line(&r, "");
    send_line(&r, "{\"jsonrpc\":\"2.0\",\"id\":6,\"method\":\"Runtime.getState\"}");
    CHECK(SEND_LIT(&r, "{\"jsonrpc\":\"2.0\",\"id\":7,"));
    step(&r);
    CHECK_INT(lines_waiting(&r), 2);
    REQUIRE(pop_line(&r));
    CHECK_HAS(r.line, "\"id\":5,");
    REQUIRE(pop_line(&r));
    CHECK_HAS(r.line, "\"id\":6,");
    CHECK(SEND_LIT(&r, "\"method\":\"Runtime.getState\"}\n"));
    step(&r);
    REQUIRE(pop_line(&r));
    CHECK_HAS(r.line, "\"id\":7,");
    rig_stop(&r);
}

/* Sends n bytes of 'x' (the adapter is polled whenever the socket is full). */
static int send_filler(Rig *r, size_t n)
{
    char chunk[65536];
    memset(chunk, 'x', sizeof chunk);
    while (n > 0) {
        size_t k = n < sizeof chunk ? n : sizeof chunk;
        if (!send_raw(r, chunk, k)) {
            return 0;
        }
        n -= k;
    }
    return 1;
}

/* Polls until the adapter closed the connection. */
static int wait_eof(Rig *r)
{
    int i;
    for (i = 0; i < 300 && !r->eof; i++) {
        step(r);
    }
    return r->eof;
}

static void test_a_line_over_the_cap_ends_the_connection(void)
{
    Rig r;
    scryport_config c = full_config();

    reset_app();

    /* An unterminated line: exactly at the cap it is still a partial line ... */
    REQUIRE(rig_start(&r, &c));
    CHECK(send_filler(&r, MAX_LINE));
    {
        int i;
        for (i = 0; i < 40; i++) {
            step(&r);
        }
    }
    CHECK(!r.eof);
    CHECK(find_adapter_fd(&r) >= 0);
    /* ... and a line of exactly the cap length is parsed (and is not JSON here). */
    send_line(&r, "");
    REQUIRE(wait_line(&r, 40));
    CHECK_HAS(r.line, "\"code\":-32700");
    CHECK(!r.eof);
    CHECK_HAS(call(&r, "Application.getInfo", NULL), "\"result\"");
    rig_stop(&r);

    /* one byte more, unterminated */
    REQUIRE(rig_start(&r, &c));
    send_filler(&r, MAX_LINE + 1);
    CHECK(wait_eof(&r));
    CHECK_INT(find_adapter_fd(&r), -1);
    {
        int calls = g_state_calls, i;
        for (i = 0; i < 5; i++) {
            scryport_poll(); /* the adapter is inert: it does nothing */
        }
        CHECK_INT(g_state_calls, calls);
    }
    /* it does not reconnect */
    CHECK(accept(r.lfd, NULL, NULL) == -1);
    rig_stop(&r);

    /* a terminated line over the cap */
    REQUIRE(rig_start(&r, &c));
    send_filler(&r, MAX_LINE + 1);
    send_raw(&r, "\n", 1);
    CHECK(wait_eof(&r));
    CHECK_INT(find_adapter_fd(&r), -1);
    rig_stop(&r);
}

static void test_a_response_over_the_cap_becomes_an_error_and_keeps_the_connection(void)
{
    Rig r;
    scryport_config c = full_config();
    size_t base, fill;
    const char *line;

    reset_app();
    g_big = malloc(MAX_LINE + 16);
    REQUIRE(g_big != NULL);
    g_state_mode = ST_BIG;
    REQUIRE(rig_start(&r, &c));

    /* The line, line feed included, may be exactly MAX_LINE bytes long. */
    g_big[0] = '\0';
    line = call(&r, "Runtime.getState", NULL);
    base = strlen(line);
    fill = MAX_LINE - 1 - base;
    memset(g_big, 'x', fill);
    g_big[fill] = '\0';
    send_line(&r, "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"Runtime.getState\"}");
    REQUIRE(wait_line(&r, 20000));
    CHECK_INT(strlen(r.line), MAX_LINE - 1);
    CHECK_HAS(r.line, "\"id\":2,\"result\":{\"frame\":");

    /* One byte more does not fit: an error with the same id, and the connection stays. */
    g_big[fill] = 'x';
    g_big[fill + 1] = '\0';
    send_line(&r, "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"Runtime.getState\"}");
    REQUIRE(wait_line(&r, 20000));
    CHECK_STR(r.line, "{\"jsonrpc\":\"2.0\",\"id\":3,\"error\":{\"code\":-32000,\"message\":"
                      "\"result exceeds the 16 MiB message limit\"}}");
    CHECK(!r.eof);
    g_state_mode = ST_OK;
    r.next_id = 3;
    CHECK_HAS(call(&r, "Runtime.getState", NULL), "\"result\"");

    /* A whole 16 MiB string is over the cap by far. */
    g_state_mode = ST_BIG;
    memset(g_big, 'x', MAX_LINE + 8);
    g_big[MAX_LINE + 8] = '\0';
    send_line(&r, "{\"jsonrpc\":\"2.0\",\"id\":9,\"method\":\"Runtime.getState\"}");
    REQUIRE(wait_line(&r, 20000));
    CHECK_HAS(r.line, "\"id\":9,\"error\":{\"code\":-32000,");
    g_state_mode = ST_OK;
    r.next_id = 9;
    CHECK_HAS(call(&r, "Application.getInfo", NULL), "\"result\"");
    rig_stop(&r);
    free(g_big);
    g_big = NULL;
}

static void test_connection_loss_makes_the_adapter_inert(void)
{
    Rig r;
    scryport_config c = full_config();
    int calls, i;

    reset_app();
    REQUIRE(rig_start(&r, &c));
    send_line(&r, "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"Renderer.waitFrames\",\"params\":{\"count\":5}}");
    step(&r);
    CHECK(find_adapter_fd(&r) >= 0);
    close(r.cfd);
    r.cfd = -1;
    scryport_poll(); /* end of file: the adapter closes its socket and drops what it holds */
    CHECK_INT(find_adapter_fd(&r), -1);
    calls = g_state_calls + g_scene_calls + g_metrics_calls;
    for (i = 0; i < 10; i++) {
        scryport_poll();
    }
    CHECK_INT(g_state_calls + g_scene_calls + g_metrics_calls, calls);
    CHECK(accept(r.lfd, NULL, NULL) == -1); /* no reconnect */
    scryport_shutdown();
    scryport_shutdown();
    rig_stop(&r);
}

static void test_the_adapter_stays_off_without_the_environment_variable(void)
{
    Rig r;
    scryport_config c = full_config();
    char longpath[300];
    int i;

    reset_app();
    c.state = state_cb;
    c.scene = count_scene;
    REQUIRE(rig_listen(&r));

    unsetenv(ENV_SOCKET);
    scryport_init(&c);
    for (i = 0; i < 3; i++) {
        scryport_poll();
    }
    CHECK(accept(r.lfd, NULL, NULL) == -1);

    setenv(ENV_SOCKET, "", 1);
    scryport_init(&c);
    scryport_poll();
    CHECK(accept(r.lfd, NULL, NULL) == -1);

    setenv(ENV_SOCKET, "/nonexistent/dir/debug.sock", 1);
    scryport_init(&c);
    scryport_poll();
    CHECK(accept(r.lfd, NULL, NULL) == -1);

    memset(longpath, 'x', sizeof longpath - 1);
    longpath[sizeof longpath - 1] = '\0';
    longpath[0] = '/';
    setenv(ENV_SOCKET, longpath, 1);
    scryport_init(&c);
    scryport_poll();
    CHECK(accept(r.lfd, NULL, NULL) == -1);

    scryport_init(NULL);
    scryport_poll();
    scryport_shutdown();
    CHECK_INT(g_state_calls + g_scene_calls + g_metrics_calls, 0);
    rig_stop(&r);
}

static void test_init_twice_and_shutdown_are_safe(void)
{
    Rig r;
    scryport_config c = full_config();
    int second;
    char probe;

    reset_app();
    scryport_poll(); /* before init */
    scryport_shutdown();
    scryport_shutdown();
    REQUIRE(rig_start(&r, &c));
    CHECK_HAS(call(&r, "Application.getInfo", NULL), "\"result\"");
    CHECK_HAS(call(&r, "Application.getInfo", NULL), "\"result\"");

    /* A second init closes the first connection and starts over (the frame counter too). */
    scryport_init(&c);
    second = accept_adapter(&r);
    REQUIRE(second != -1);
    CHECK_INT(recv(r.cfd, &probe, 1, 0), 0); /* the first connection was closed */
    close(r.cfd);
    r.cfd = second;
    r.next_id = 0;
    CHECK_HAS(call(&r, "Runtime.getState", NULL), "\"result\":{\"frame\":1,");
    rig_stop(&r);
    scryport_poll(); /* after shutdown */
}

static void test_callbacks_cannot_reenter_the_adapter(void)
{
    Rig r;
    scryport_config c = full_config();

    reset_app();
    g_state_mode = ST_REENTRANT;
    REQUIRE(rig_start(&r, &c));
    CHECK_HAS(call(&r, "Runtime.getState", NULL), "\"state\":{}}}");
    g_state_mode = ST_OK;
    CHECK_HAS(call(&r, "Runtime.getState", NULL), "\"result\":{\"frame\":2,");
    rig_stop(&r);
}

static void test_unsent_bytes_are_kept_for_the_next_poll(void)
{
    Rig r;
    scryport_config rows;
    int fd, bufsize = 4096, polls = 0;
    const char *request_line = "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"Scene.getTree\",\"params\":{\"limit\":20000}}";
    size_t len;

    reset_app();
    memset(&rows, 0, sizeof rows);
    rows.app_name = "big";
    rows.scene = row_scene;
    REQUIRE(rig_start(&r, &rows));
    fd = find_adapter_fd(&r);
    REQUIRE(fd >= 0);
    /* Small buffers on both ends, so the response of about 1 MB cannot be sent in one poll. */
    CHECK(setsockopt(fd, SOL_SOCKET, SO_SNDBUF, &bufsize, sizeof bufsize) == 0);
    CHECK(setsockopt(r.cfd, SOL_SOCKET, SO_RCVBUF, &bufsize, sizeof bufsize) == 0);

    send_line(&r, request_line);
    step(&r);
    CHECK(r.in_len > 0 && memchr(r.in, '\n', r.in_len) == NULL); /* a part of it, no complete line */
    while (!pop_line(&r) && polls < 1000000 && !r.eof) {
        step(&r);
        polls++;
    }
    REQUIRE(r.line != NULL);
    len = strlen(r.line);
    CHECK(polls > 10);
    CHECK(len > 500000);
    {
        const char *prefix = "{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"frame\":1,\"nodes\":[{\"id\":\"n\"";
        CHECK(strncmp(r.line, prefix, strlen(prefix)) == 0);
    }
    CHECK_INT(count_of(r.line, "{\"id\":\"n\""), 20000);
    CHECK_STR(r.line + len - 19, ",\"truncated\":true}}");
    CHECK(strchr(r.line, '\n') == NULL);

    /* End of file from the peer: the adapter closes and goes inert. */
    shutdown(r.cfd, SHUT_RDWR);
    scryport_poll();
    CHECK_INT(find_adapter_fd(&r), -1);
    rig_stop(&r);
}

static void test_the_socket_is_non_blocking_and_close_on_exec(void)
{
    Rig r;
    scryport_config c = full_config();
    int fd;

    reset_app();
    REQUIRE(rig_start(&r, &c));
    fd = find_adapter_fd(&r);
    REQUIRE(fd >= 0);
    CHECK((fcntl(fd, F_GETFD) & FD_CLOEXEC) != 0);
    CHECK((fcntl(fd, F_GETFL) & O_NONBLOCK) != 0);
    rig_stop(&r);
}

static void test_writer_misuse_fails_the_request(void)
{
    static const int modes[] = {ST_KEY_OUTSIDE,   ST_VALUE_NO_KEY,  ST_KEY_KEY,         ST_MISMATCH_ARRAY,
                                ST_MISMATCH_OBJECT, ST_SECOND_TOP,  ST_NAN,             ST_INFINITY,
                                ST_RAW_SYNTAX,    ST_RAW_UTF8,      ST_RAW_TRAILING,    ST_RAW_EMPTY,
                                ST_RAW_TOO_DEEP,  ST_TOO_DEEP,      ST_UNCLOSED,        ST_DANGLING_KEY,
                                ST_KEY_AT_END,    ST_NOT_OBJECT_INT, ST_NOT_OBJECT_ARRAY, ST_NOTHING,
                                ST_AFTER_FAILURE};
    static const int metric_modes[] = {MT_VALUE_NO_KEY, MT_CLOSE_EXTRA, MT_UNCLOSED, MT_KEY_KEY, MT_NAN};
    Rig r;
    scryport_config c = full_config();
    unsigned i;

    reset_app();
    REQUIRE(rig_start(&r, &c));
    for (i = 0; i < sizeof modes / sizeof modes[0]; i++) {
        g_case = (int)i;
        g_state_mode = modes[i];
        CHECK_ERROR(call(&r, "Runtime.getState", NULL), -32000, "the application state could not be encoded");
        g_state_mode = ST_OK;
        CHECK_HAS(call(&r, "Runtime.getState", NULL), "\"state\":{\"camera\":");
    }
    g_state_mode = ST_RETURNS_ERROR;
    CHECK_ERROR(call(&r, "Runtime.getState", NULL), -32000, "the application failed to produce its state");
    g_state_mode = ST_OK;

    for (i = 0; i < sizeof metric_modes / sizeof metric_modes[0]; i++) {
        g_case = (int)i;
        g_metrics_mode = metric_modes[i];
        CHECK_ERROR(call(&r, "Renderer.getMetrics", NULL), -32000, "an extra metric could not be encoded");
        g_metrics_mode = MT_OK;
        CHECK_HAS(call(&r, "Renderer.getMetrics", NULL), "\"extra\":{\"draw_calls\":42,");
    }
    g_metrics_mode = MT_RETURNS_ERROR;
    CHECK_ERROR(call(&r, "Renderer.getMetrics", NULL), -32000, "the application failed to produce its metrics");
    g_metrics_mode = MT_OK;
    g_case = 0;
    CHECK_HAS(call(&r, "Application.getInfo", NULL), "\"result\"");

    /* The functions tolerate NULL (what scryport_node_props returns for a node that is not part
     * of the result). */
    scryport_json_object_begin(NULL);
    scryport_json_object_end(NULL);
    scryport_json_array_begin(NULL);
    scryport_json_array_end(NULL);
    scryport_json_key(NULL, "k");
    scryport_json_string(NULL, "v");
    scryport_json_int(NULL, 1);
    scryport_json_uint(NULL, 1);
    scryport_json_double(NULL, 1);
    scryport_json_bool(NULL, 1);
    scryport_json_null(NULL);
    scryport_json_raw(NULL, "1", 1);
    CHECK(scryport_node(NULL, "a", "b", NULL, 1, NULL, -1) == 0);
    CHECK(scryport_node_props(NULL) == NULL);
    scryport_begin_children(NULL);
    scryport_end_children(NULL);
    CHECK(scryport_skip_children(NULL) == 1);
    rig_stop(&r);
}

static void test_the_writer_accepts_valid_use(void)
{
    Rig r;
    scryport_config c = full_config();

    reset_app();
    REQUIRE(rig_start(&r, &c));

    g_state_mode = ST_DEEP_OK;
    {
        const char *line = call(&r, "Runtime.getState", NULL);
        CHECK_HAS(line, "\"state\":{\"a\":[[[[");
        CHECK_INT(count_of(line, "["), 63);
    }
    g_state_mode = ST_RAW_DEEP_OK;
    CHECK_INT(count_of(call(&r, "Runtime.getState", NULL), "["), 63);

    /* scryport_json_raw: validated, white space outside strings dropped, strings kept as they are */
    g_state_mode = ST_RAW_OK;
    {
        const char *line = call(&r, "Runtime.getState", NULL);
        CHECK_HAS(line, "\"state\":{\"a\":{\"x\":[1,2.50,\"a b\\n\"],\"y\":null},\"b\":\"\\u00e9 \\\" \xc3\xa9 \","
                        "\"c\":-1.5e3,\"d\":[]}}}");
        CHECK(strchr(line, '\n') == NULL);
    }
    g_state_mode = ST_RAW_TOP;
    CHECK_HAS(call(&r, "Runtime.getState", NULL), "\"state\":{\"k\":1}}}");

    /* Invalid UTF-8 comes out as U+FFFD, byte by byte. */
    g_state_mode = ST_UTF8;
    CHECK_HAS(call(&r, "Runtime.getState", NULL),
              "\"state\":{\"k\xEF\xBF\xBD\":\"bad \xEF\xBF\xBD\xEF\xBF\xBD ok \xc3\xa9 "
              "\xEF\xBF\xBD\xEF\xBF\xBD\xEF\xBF\xBD \xf0\x9f\x98\x80 \xEF\xBF\xBD\xEF\xBF\xBD\"}}}");

    g_state_mode = ST_CONTROL;
    CHECK_HAS(call(&r, "Runtime.getState", NULL),
              "\"state\":{\"s\":\"\\u0001\\u007f\\\"\\\\\\n\\r\\t\\u0008/\"}}}");

    g_state_mode = ST_NULL_STRING;
    CHECK_HAS(call(&r, "Runtime.getState", NULL), "\"state\":{\"s\":null}}}");

    g_state_mode = ST_NUMBERS;
    CHECK_HAS(call(&r, "Runtime.getState", NULL),
              "\"state\":{\"a\":1.5,\"b\":-0.25,\"c\":0.10000000000000001,\"d\":1e+22,\"e\":100,"
              "\"f\":-9223372036854775808,\"g\":18446744073709551615,\"h\":true,\"i\":false,\"j\":null}}}");
    rig_stop(&r);
}

static void test_numbers_do_not_depend_on_the_locale(void)
{
    static const char *const names[] = {"de_DE.UTF-8", "de_DE.utf8", "fr_FR.UTF-8", "fr_FR.utf8",
                                        "de_DE",        "fr_FR",       "nl_NL.UTF-8", "ru_RU.UTF-8", NULL};
    Rig r;
    scryport_config c = full_config();
    const char *line;
    int i, found = 0;

    reset_app();
    for (i = 0; names[i] != NULL && !found; i++) {
        if (setlocale(LC_NUMERIC, names[i]) != NULL) {
            const struct lconv *lc = localeconv();
            found = lc != NULL && lc->decimal_point != NULL && strcmp(lc->decimal_point, ".") != 0;
            if (!found) {
                setlocale(LC_NUMERIC, "C");
            }
        }
    }
    if (!found) {
        printf("scryport_test: skipping the locale assertions: no locale with a decimal comma is installed\n");
        return;
    }
    {
        char probe[32];
        snprintf(probe, sizeof probe, "%.1f", 1.5);
        CHECK(strchr(probe, ',') != NULL || strchr(probe, '.') == NULL); /* the locale is in effect */
    }
    REQUIRE(rig_start(&r, &c));
    g_state_mode = ST_NUMBERS;
    line = call(&r, "Runtime.getState", NULL);
    CHECK_HAS(line, "\"a\":1.5,\"b\":-0.25,\"c\":0.10000000000000001,\"d\":1e+22,\"e\":100,");
    sleep_ms(3);
    g_state_mode = ST_OK;
    line = call(&r, "Renderer.getMetrics", NULL);
    CHECK(is_fixed2(strstr(line, "\"fps\":") + 6));
    CHECK(is_fixed2(strstr(line, "\"avg\":") + 6));
    g_state_mode = ST_OK;
    CHECK_HAS(call(&r, "Runtime.getState", NULL), "\"yaw\":0.5,\"pitch\":0.25,\"distance\":10}");
    rig_stop(&r);
    setlocale(LC_NUMERIC, "C");
}

/* One raw number through the state, props and metrics writers: ok says whether it is accepted. */
static void check_raw_number(const char *text, int ok)
{
    Rig r;
    scryport_config c = full_config();
    const char *line;
    char want[512];

    reset_app();
    REQUIRE(rig_start(&r, &c));
    g_raw_text = text;
    g_raw_len = strlen(text);
    snprintf(want, sizeof want, "\"x\":%s}", text);

    g_state_mode = ST_RAW_TEXT;
    line = call(&r, "Runtime.getState", NULL);
    if (ok) {
        CHECK_HAS(line, want);
    } else {
        CHECK_ERROR(line, -32000, "the application state could not be encoded");
    }
    g_state_mode = ST_OK;
    g_props_mode = PR_RAW_TEXT;
    line = call(&r, "Scene.getNode", "{\"id\":\"a\"}");
    if (ok) {
        CHECK_HAS(line, want);
    } else {
        CHECK_ERROR(line, -32000, "the props of a scene node could not be encoded");
    }
    g_props_mode = PR_OK;
    g_metrics_mode = MT_RAW_TEXT;
    line = call(&r, "Renderer.getMetrics", NULL);
    if (ok) {
        CHECK_HAS(line, want);
    } else {
        CHECK_ERROR(line, -32000, "an extra metric could not be encoded");
    }
    g_metrics_mode = MT_OK;
    CHECK_HAS(call(&r, "Application.getInfo", NULL), "\"result\""); /* the connection is fine */
    rig_stop(&r);
}

static void check_raw_numbers(void)
{
    static const char *const bad[] = {"1e400", "-1e309", "1e309", "1.8e308", "-1.8e308", "0.5e309", "10e308",
                                      "1E+400", "123456789e301", "1e99999999999999999999", NULL};
    static const char *const good[] = {"1.7976931348623157e308", "-1.7976931348623157e308", "0", "-0.5",
                                       "1e-400", "1e308", "0e999999", "0.000e400", "123.5e-1000000", "1e-99999999999999999999",
                                       "9007199254740993", NULL};
    char big[512];
    int i;

    for (i = 0; bad[i] != NULL; i++) {
        g_case = i;
        check_raw_number(bad[i], 0);
    }
    for (i = 0; good[i] != NULL; i++) {
        g_case = 100 + i;
        check_raw_number(good[i], 1);
    }
    memset(big, '9', 400);
    big[400] = '\0';
    g_case = 200;
    check_raw_number(big, 0);
    big[308] = '\0'; /* 308 digits: below 1e308 */
    g_case = 201;
    check_raw_number(big, 1);
    g_case = 0;
}

static void test_raw_numbers_outside_the_double_range_fail_the_request(void)
{
    check_raw_numbers();
}

static void test_raw_number_check_does_not_depend_on_the_locale(void)
{
    static const char *const names[] = {"de_DE.UTF-8", "de_DE.utf8", "fr_FR.UTF-8", "fr_FR.utf8",
                                        "de_DE",        "fr_FR",       "nl_NL.UTF-8", "ru_RU.UTF-8", NULL};
    int i, found = 0;

    for (i = 0; names[i] != NULL && !found; i++) {
        if (setlocale(LC_NUMERIC, names[i]) != NULL) {
            const struct lconv *lc = localeconv();
            found = lc != NULL && lc->decimal_point != NULL && strcmp(lc->decimal_point, ".") != 0;
            if (!found) {
                setlocale(LC_NUMERIC, "C");
            }
        }
    }
    if (!found) {
        printf("scryport_test: skipping the locale assertions: no locale with a decimal comma is installed\n");
        return;
    }
    check_raw_numbers();
    setlocale(LC_NUMERIC, "C");
}

static void test_error_messages_cap_the_echoed_request_text(void)
{
    Rig r;
    scryport_config c = full_config();
    size_t n = 3000000, i;
    char *text;
    const char *line;
    char want[700];

    reset_app();
    REQUIRE(rig_start(&r, &c));

    /* 3,000,000 bytes of 0x7F: echoed whole, the error line would exceed 16 MiB and be dropped */
    text = malloc(n + 1);
    REQUIRE(text != NULL);
    memset(text, 0x7F, n);
    text[n] = '\0';
    line = call(&r, text, NULL);
    CHECK_HAS(line, "\"error\":{\"code\":-32601,\"message\":\"method not found: ");
    CHECK_HAS(line, "\xE2\x80\xA6\"}");
    CHECK(strlen(line) < 4096);
    free(text);

    /* a character that straddles byte 256 is dropped whole: 255 bytes, then the marker */
    text = malloc(1024);
    REQUIRE(text != NULL);
    memset(text, 'a', 255);
    strcpy(text + 255, "\xC3\xA9\xC3\xA9\xC3\xA9");
    line = call(&r, text, NULL);
    memset(text + 255, 0, 1);
    snprintf(want, sizeof want, "\"message\":\"method not found: %s\xE2\x80\xA6\"}", text);
    CHECK_HAS(line, want);
    free(text);

    /* exactly 256 bytes are echoed unchanged */
    text = malloc(1024);
    REQUIRE(text != NULL);
    memset(text, 'b', 256);
    text[256] = '\0';
    line = call(&r, text, NULL);
    snprintf(want, sizeof want, "\"message\":\"method not found: %s\"}", text);
    CHECK_HAS(line, want);
    free(text);

    /* a node id of 100,000 bytes */
    text = malloc(100000 + 16);
    REQUIRE(text != NULL);
    memcpy(text, "{\"id\":\"", 7);
    for (i = 0; i < 100000; i++) {
        text[7 + i] = 'q';
    }
    memcpy(text + 7 + 100000, "\"}", 3);
    line = call(&r, "Scene.getNode", text);
    CHECK_HAS(line, "\"error\":{\"code\":-32001,\"message\":\"no node '");
    CHECK_HAS(line, "\xE2\x80\xA6'\"}");
    CHECK(strlen(line) < 4096);
    free(text);

    CHECK_HAS(call(&r, "Application.getInfo", NULL), "\"result\"");
    rig_stop(&r);
}

/* ==== Phase 5: Renderer.captureFrame, Input.dispatchEvent, Log ================================= */

static scryport_config ext_config(scryport_capture_fn capture, scryport_dispatch_fn dispatch, int log)
{
    scryport_config c = full_config();
    c.capture = capture;
    c.dispatch = dispatch;
    c.log = log;
    return c;
}

/* ---- the capture callback ---- */

enum {
    CAP_PADDED,        /* stride 16: four bytes of padding after each row */
    CAP_TIGHT,         /* stride 12 */
    CAP_NEGATIVE,      /* bottom row first in memory, stride -12 */
    CAP_NEGATIVE_PAD,  /* bottom row first, stride -16 */
    CAP_TOO_LARGE,     /* 10,000 x 10,000 with a tiny buffer */
    CAP_ONE_TOO_MANY,  /* 2^26 + 1 pixels */
    CAP_ZERO_WIDTH,
    CAP_NEGATIVE_HEIGHT,
    CAP_SHORT_STRIDE,
    CAP_STRIDE_MAX,    /* a stride whose rows do not fit in the address space */
    CAP_STRIDE_MIN,
    CAP_NULL_PIXELS,
    CAP_RETURNS_1,     /* returns 1 without calling scryport_frame_rgba */
    CAP_NO_CALL,       /* returns 0 without calling scryport_frame_rgba */
    CAP_TWICE,         /* two valid calls */
    CAP_OK_THEN_1      /* one valid call, then returns 1 */
};

static int g_cap_mode;
static int g_cap_calls;

/* The image: 3 x 2 pixels, bytes 1..12 in the top row and 101..112 in the bottom row. */
static void image_rows(unsigned char *top, unsigned char *bottom)
{
    int i;
    for (i = 0; i < 12; i++) {
        top[i] = (unsigned char)(1 + i);
        bottom[i] = (unsigned char)(101 + i);
    }
}

static int cap_cb(scryport_frame *f, void *user)
{
    unsigned char buf[64];
    unsigned char top[12], bottom[12];
    int rc;

    (void)user;
    g_cap_calls++;
    memset(buf, 0xEE, sizeof buf);
    image_rows(top, bottom);
    switch (g_cap_mode) {
    case CAP_PADDED:
        memcpy(buf, top, 12);
        memcpy(buf + 16, bottom, 12);
        return scryport_frame_rgba(f, 3, 2, 16, buf);
    case CAP_TIGHT:
        memcpy(buf, top, 12);
        memcpy(buf + 12, bottom, 12);
        return scryport_frame_rgba(f, 3, 2, 12, buf);
    case CAP_NEGATIVE:
        memcpy(buf, bottom, 12);
        memcpy(buf + 12, top, 12);
        return scryport_frame_rgba(f, 3, 2, -12, buf + 12);
    case CAP_NEGATIVE_PAD:
        memcpy(buf, bottom, 12);
        memcpy(buf + 16, top, 12);
        return scryport_frame_rgba(f, 3, 2, -16, buf + 16);
    case CAP_TOO_LARGE:
        return scryport_frame_rgba(f, 10000, 10000, 40000, buf);
    case CAP_ONE_TOO_MANY:
        return scryport_frame_rgba(f, 67108865, 1, (ptrdiff_t)67108865 * 4, buf);
    case CAP_ZERO_WIDTH:
        return scryport_frame_rgba(f, 0, 2, 12, buf);
    case CAP_NEGATIVE_HEIGHT:
        return scryport_frame_rgba(f, 3, -1, 12, buf);
    case CAP_SHORT_STRIDE:
        return scryport_frame_rgba(f, 3, 2, 8, buf);
    case CAP_STRIDE_MAX:
        return scryport_frame_rgba(f, 2, 33554432, PTRDIFF_MAX, buf);
    case CAP_STRIDE_MIN:
        return scryport_frame_rgba(f, 2, 2, PTRDIFF_MIN, buf);
    case CAP_NULL_PIXELS:
        return scryport_frame_rgba(f, 3, 2, 12, NULL);
    case CAP_RETURNS_1:
        return 1;
    case CAP_NO_CALL:
        return 0;
    case CAP_TWICE:
        memcpy(buf, top, 12);
        memcpy(buf + 12, bottom, 12);
        rc = scryport_frame_rgba(f, 3, 2, 12, buf);
        return rc != 0 ? rc : scryport_frame_rgba(f, 3, 2, 12, buf);
    case CAP_OK_THEN_1:
        memcpy(buf, top, 12);
        memcpy(buf + 12, bottom, 12);
        (void)scryport_frame_rgba(f, 3, 2, 12, buf);
        return 1;
    default:
        return 1;
    }
}

static int path_exists(const char *path)
{
    struct stat st;
    return lstat(path, &st) == 0;
}

/* The whole file, or NULL. */
static unsigned char *read_all(const char *path, size_t *n)
{
    FILE *f = fopen(path, "rb");
    unsigned char *p;
    long len;

    if (f == NULL) {
        return NULL;
    }
    if (fseek(f, 0, SEEK_END) != 0 || (len = ftell(f)) < 0 || fseek(f, 0, SEEK_SET) != 0) {
        fclose(f);
        return NULL;
    }
    p = malloc((size_t)len + 1);
    if (p == NULL || fread(p, 1, (size_t)len, f) != (size_t)len) {
        free(p);
        fclose(f);
        return NULL;
    }
    fclose(f);
    *n = (size_t)len;
    return p;
}

static void capture_params(const Rig *r, const char *name, char *out, size_t cap)
{
    snprintf(out, cap, "{\"path\":\"%s/%s\"}", r->dir, name);
}

static void test_capture_writes_the_pixels_top_row_first(void)
{
    static const int modes[] = {CAP_PADDED, CAP_TIGHT, CAP_NEGATIVE, CAP_NEGATIVE_PAD};
    unsigned char want[24];
    Rig r;
    scryport_config c = ext_config(cap_cb, NULL, 0);
    mode_t old = umask(0);
    unsigned i;

    image_rows(want, want + 12);
    reset_app();
    g_cap_calls = 0;
    REQUIRE(rig_start(&r, &c));
    for (i = 0; i < sizeof modes / sizeof modes[0]; i++) {
        char name[32], params[400], path[400], frame_text[80];
        const char *line;
        unsigned char *got;
        size_t n = 0;
        struct stat st;

        g_case = (int)i;
        g_cap_mode = modes[i];
        snprintf(name, sizeof name, "f%u.rgba", i);
        capture_params(&r, name, params, sizeof params);
        snprintf(path, sizeof path, "%s/%s", r.dir, name);
        line = call(&r, "Renderer.captureFrame", params);
        snprintf(frame_text, sizeof frame_text, "\"result\":{\"frame\":%u,\"width\":3,\"height\":2,\"format\":\"rgba8\"}}",
                 i + 1);
        CHECK_HAS(line, frame_text);
        got = read_all(path, &n);
        REQUIRE(got != NULL);
        CHECK_INT(n, 24);
        CHECK(n == 24 && memcmp(got, want, 24) == 0);
        free(got);
        CHECK_INT(stat(path, &st), 0);
        CHECK_INT(st.st_mode & 0777, 0600);
        unlink(path);
    }
    g_case = 0;
    CHECK_INT(g_cap_calls, 4);
    CHECK_HAS(call(&r, "Application.getInfo", NULL), "\"result\"");
    rig_stop(&r);
    umask(old);
}

static void test_capture_never_writes_to_an_existing_file_or_a_symlink(void)
{
    Rig r;
    scryport_config c = ext_config(cap_cb, NULL, 0);
    char file[400], link[400], target[400], params[500];
    unsigned char *got;
    size_t n = 0;
    struct stat st;
    FILE *f;
    const char *line;

    reset_app();
    g_cap_calls = 0;
    g_cap_mode = CAP_TIGHT;
    REQUIRE(rig_start(&r, &c));
    snprintf(file, sizeof file, "%s/existing.rgba", r.dir);
    snprintf(link, sizeof link, "%s/link.rgba", r.dir);
    snprintf(target, sizeof target, "%s/target.rgba", r.dir);
    f = fopen(file, "wb");
    REQUIRE(f != NULL);
    fputs("keep", f);
    fclose(f);
    f = fopen(target, "wb");
    REQUIRE(f != NULL);
    fputs("keep", f);
    fclose(f);
    REQUIRE(symlink(target, link) == 0);

    capture_params(&r, "existing.rgba", params, sizeof params);
    line = call(&r, "Renderer.captureFrame", params);
    CHECK_HAS(line, "\"error\":{\"code\":-32000,\"message\":\"the frame could not be written: ");
    got = read_all(file, &n);
    REQUIRE(got != NULL);
    CHECK_INT(n, 4);
    CHECK(n == 4 && memcmp(got, "keep", 4) == 0);
    free(got);

    capture_params(&r, "link.rgba", params, sizeof params);
    line = call(&r, "Renderer.captureFrame", params);
    CHECK_HAS(line, "\"error\":{\"code\":-32000,\"message\":\"the frame could not be written: ");
    got = read_all(target, &n);
    REQUIRE(got != NULL);
    CHECK_INT(n, 4);
    CHECK(n == 4 && memcmp(got, "keep", 4) == 0);
    free(got);
    CHECK_INT(lstat(link, &st), 0);
    CHECK(S_ISLNK(st.st_mode)); /* the link is still there, and so are the files it was aimed at */
    CHECK_INT(g_cap_calls, 2);
    CHECK_HAS(call(&r, "Application.getInfo", NULL), "\"result\"");

    unlink(file);
    unlink(link);
    unlink(target);
    rig_stop(&r);
}

static void test_capture_failures_are_errors_and_leave_no_file(void)
{
    static const struct {
        int mode;
        const char *message;
    } cases[] = {
        {CAP_TOO_LARGE, "the frame is too large"},
        {CAP_ONE_TOO_MANY, "the frame is too large"},
        {CAP_ZERO_WIDTH, "the frame size is invalid"},
        {CAP_NEGATIVE_HEIGHT, "the frame size is invalid"},
        {CAP_SHORT_STRIDE, "the frame size is invalid"},
        {CAP_STRIDE_MAX, "the frame size is invalid"},
        {CAP_STRIDE_MIN, "the frame size is invalid"},
        {CAP_NULL_PIXELS, "the application failed to produce a frame"},
        {CAP_RETURNS_1, "the application failed to produce a frame"},
        {CAP_NO_CALL, "the application failed to produce a frame"},
        {CAP_TWICE, "the application failed to produce a frame"},
        {CAP_OK_THEN_1, "the application failed to produce a frame"},
    };
    Rig r;
    scryport_config c = ext_config(cap_cb, NULL, 0);
    char params[400], path[400];
    unsigned i;

    reset_app();
    g_cap_calls = 0;
    REQUIRE(rig_start(&r, &c));
    snprintf(path, sizeof path, "%s/fail.rgba", r.dir);
    capture_params(&r, "fail.rgba", params, sizeof params);
    for (i = 0; i < sizeof cases / sizeof cases[0]; i++) {
        g_case = (int)i;
        g_cap_mode = cases[i].mode;
        CHECK_ERROR(call(&r, "Renderer.captureFrame", params), -32000, cases[i].message);
        CHECK(!path_exists(path));
    }
    g_case = 0;
    CHECK_INT(g_cap_calls, (int)(sizeof cases / sizeof cases[0]));

    /* a file that cannot be created (the directory does not exist) */
    {
        char bad[400];
        const char *line;
        snprintf(bad, sizeof bad, "{\"path\":\"%s/missing-dir/f.rgba\"}", r.dir);
        g_cap_mode = CAP_TIGHT;
        line = call(&r, "Renderer.captureFrame", bad);
        CHECK_HAS(line, "\"error\":{\"code\":-32000,\"message\":\"the frame could not be written: ");
    }

    /* and the connection works as before */
    CHECK_HAS(call(&r, "Application.getInfo", NULL), "\"result\"");
    rig_stop(&r);
}

static void test_capture_path_must_be_a_string(void)
{
    static const char *const bad[] = {"{}", "null", "{\"path\":5}", "{\"path\":null}", "{\"path\":[\"a\"]}"};
    Rig r;
    scryport_config c = ext_config(cap_cb, NULL, 0);
    unsigned i;

    reset_app();
    g_cap_calls = 0;
    g_cap_mode = CAP_TIGHT;
    REQUIRE(rig_start(&r, &c));
    for (i = 0; i < sizeof bad / sizeof bad[0]; i++) {
        g_case = (int)i;
        CHECK_ERROR(call(&r, "Renderer.captureFrame", bad[i]), -32602, "'path' must be a string");
    }
    g_case = 0;
    CHECK_ERROR(call(&r, "Renderer.captureFrame", "{\"path\":\"a\\u0000b\"}"), -32602,
                "'path' must not contain a NUL byte");
    CHECK_INT(g_cap_calls, 0);
    rig_stop(&r);
}

/* ---- the dispatch callback ---- */

typedef struct Rec {
    int type, x, y, button, dx, dy;
    int has_key, has_text;
    char key[40];
    char text[80];
} Rec;

#define MAX_REC 80

static Rec g_rec[MAX_REC];
static int g_nrec;
static int g_fail_at = -1; /* the index of the call that returns 1 */
static int g_dispatch_logs;

static int dispatch_cb(const scryport_event *e, void *user)
{
    int index = g_nrec++;

    (void)user;
    if (index < MAX_REC) {
        Rec *r = &g_rec[index];
        memset(r, 0, sizeof *r);
        r->type = (int)e->type;
        r->x = e->x;
        r->y = e->y;
        r->button = e->button;
        r->dx = e->dx;
        r->dy = e->dy;
        if (e->key != NULL) {
            r->has_key = 1;
            snprintf(r->key, sizeof r->key, "%s", e->key);
        }
        if (e->text != NULL) {
            r->has_text = 1;
            snprintf(r->text, sizeof r->text, "%s", e->text);
        }
    }
    if (g_dispatch_logs) {
        scryport_log(SCRYPORT_LOG_INFO, "dispatched");
    }
    return index == g_fail_at ? 1 : 0;
}

static void reset_dispatch(void)
{
    memset(g_rec, 0, sizeof g_rec);
    g_nrec = 0;
    g_fail_at = -1;
    g_dispatch_logs = 0;
}

static void test_dispatch_delivers_the_events_in_order(void)
{
    Rig r;
    scryport_config c = ext_config(NULL, dispatch_cb, 0);
    const char *line;
    char many[8000];
    size_t n, i;

    reset_app();
    reset_dispatch();
    REQUIRE(rig_start(&r, &c));
    line = call(&r, "Input.dispatchEvent",
                "{\"events\":["
                "{\"type\":\"pointer_move\",\"x\":10,\"y\":-20},"
                "{\"type\":\"pointer_down\",\"x\":250,\"y\":240,\"button\":\"left\",\"extra\":true},"
                "{\"type\":\"pointer_up\",\"x\":250,\"y\":240,\"button\":\"right\"},"
                "{\"type\":\"pointer_down\",\"x\":0,\"y\":0,\"button\":\"middle\"},"
                "{\"type\":\"wheel\",\"x\":1,\"y\":2,\"dx\":-3,\"dy\":4},"
                "{\"type\":\"key_down\",\"key\":\"Return\",\"x\":9},"
                "{\"type\":\"key_up\",\"key\":\"Control_L\"},"
                "{\"type\":\"text\",\"text\":\"a\\u3042\\n\"},"
                "{\"type\":\"pointer_move\",\"x\":2147483647,\"y\":-2147483648}"
                "]}");
    CHECK_STR(line, "{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"frame\":1,\"events\":9}}");
    REQUIRE(g_nrec == 9);
    CHECK_INT(g_rec[0].type, SCRYPORT_EVENT_POINTER_MOVE);
    CHECK_INT(g_rec[0].x, 10);
    CHECK_INT(g_rec[0].y, -20);
    CHECK_INT(g_rec[0].button, 0);
    CHECK_INT(g_rec[1].type, SCRYPORT_EVENT_POINTER_DOWN);
    CHECK_INT(g_rec[1].x, 250);
    CHECK_INT(g_rec[1].y, 240);
    CHECK_INT(g_rec[1].button, 1);
    CHECK_INT(g_rec[2].type, SCRYPORT_EVENT_POINTER_UP);
    CHECK_INT(g_rec[2].button, 3);
    CHECK_INT(g_rec[3].button, 2);
    CHECK_INT(g_rec[4].type, SCRYPORT_EVENT_WHEEL);
    CHECK_INT(g_rec[4].x, 1);
    CHECK_INT(g_rec[4].y, 2);
    CHECK_INT(g_rec[4].dx, -3);
    CHECK_INT(g_rec[4].dy, 4);
    CHECK_INT(g_rec[5].type, SCRYPORT_EVENT_KEY_DOWN);
    CHECK_INT(g_rec[5].has_key, 1);
    CHECK_INT(g_rec[5].has_text, 0);
    CHECK_STR(g_rec[5].key, "Return");
    CHECK_INT(g_rec[5].x, 0); /* a field the type does not use is not passed on */
    CHECK_INT(g_rec[6].type, SCRYPORT_EVENT_KEY_UP);
    CHECK_STR(g_rec[6].key, "Control_L");
    CHECK_INT(g_rec[7].type, SCRYPORT_EVENT_TEXT);
    CHECK_INT(g_rec[7].has_text, 1);
    CHECK_INT(g_rec[7].has_key, 0);
    CHECK_STR(g_rec[7].text, "a\xE3\x81\x82\n");
    CHECK_INT(g_rec[8].x, 2147483647);
    CHECK_INT(g_rec[8].y, -2147483647 - 1);

    /* 64 events are the most */
    reset_dispatch();
    n = (size_t)snprintf(many, sizeof many, "{\"events\":[");
    for (i = 0; i < 64; i++) {
        n += (size_t)snprintf(many + n, sizeof many - n, "%s{\"type\":\"pointer_move\",\"x\":%zu,\"y\":0}", i > 0 ? "," : "", i);
    }
    snprintf(many + n, sizeof many - n, "]}");
    line = call(&r, "Input.dispatchEvent", many);
    CHECK_HAS(line, "\"result\":{\"frame\":2,\"events\":64}}");
    CHECK_INT(g_nrec, 64);
    CHECK_INT(g_rec[63].x, 63);
    rig_stop(&r);
}

static void test_dispatch_rejects_a_malformed_request_without_delivering_anything(void)
{
    static const char *const bad_int = "'%s' must be an integer from -2147483648 to 2147483647";
    static const struct {
        const char *params;
        const char *message; /* with %s for the integer cases: see below */
        const char *field;   /* the field name that fills the %s, or NULL */
    } cases[] = {
        {"{}", "'events' must be an array of 1 to 64 events", NULL},
        {"null", "'events' must be an array of 1 to 64 events", NULL},
        {"{\"events\":[]}", "'events' must be an array of 1 to 64 events", NULL},
        {"{\"events\":{}}", "'events' must be an array of 1 to 64 events", NULL},
        {"{\"events\":\"x\"}", "'events' must be an array of 1 to 64 events", NULL},
        {"{\"events\":[5]}", "event 0: must be an object", NULL},
        {"{\"events\":[{}]}", "event 0: 'type' must be a string", NULL},
        {"{\"events\":[{\"type\":3}]}", "event 0: 'type' must be a string", NULL},
        {"{\"events\":[{\"type\":\"zoom\"}]}", "event 0: unknown type 'zoom'", NULL},
        {"{\"events\":[{\"type\":\"pointer_move\",\"x\":1}]}", "event 0: ", "y"},
        {"{\"events\":[{\"type\":\"pointer_move\",\"y\":1}]}", "event 0: ", "x"},
        {"{\"events\":[{\"type\":\"pointer_move\",\"x\":1.5,\"y\":1}]}", "event 0: ", "x"},
        {"{\"events\":[{\"type\":\"pointer_move\",\"x\":\"1\",\"y\":1}]}", "event 0: ", "x"},
        {"{\"events\":[{\"type\":\"pointer_move\",\"x\":2147483648,\"y\":1}]}", "event 0: ", "x"},
        {"{\"events\":[{\"type\":\"pointer_move\",\"x\":1,\"y\":-2147483649}]}", "event 0: ", "y"},
        {"{\"events\":[{\"type\":\"pointer_move\",\"x\":1e2,\"y\":1}]}", "event 0: ", "x"},
        {"{\"events\":[{\"type\":\"pointer_down\",\"x\":1,\"y\":1,\"button\":\"fourth\"}]}",
         "event 0: 'button' must be left, middle or right", NULL},
        {"{\"events\":[{\"type\":\"pointer_up\",\"x\":1,\"y\":1}]}",
         "event 0: 'button' must be left, middle or right", NULL},
        {"{\"events\":[{\"type\":\"pointer_up\",\"x\":1,\"y\":1,\"button\":1}]}",
         "event 0: 'button' must be left, middle or right", NULL},
        {"{\"events\":[{\"type\":\"wheel\",\"x\":1,\"y\":1,\"dx\":1}]}", "event 0: ", "dy"},
        {"{\"events\":[{\"type\":\"wheel\",\"x\":1,\"y\":1,\"dy\":1}]}", "event 0: ", "dx"},
        {"{\"events\":[{\"type\":\"key_down\"}]}", "event 0: 'key' must be a non-empty string", NULL},
        {"{\"events\":[{\"type\":\"key_up\",\"key\":\"\"}]}", "event 0: 'key' must be a non-empty string", NULL},
        {"{\"events\":[{\"type\":\"key_up\",\"key\":5}]}", "event 0: 'key' must be a non-empty string", NULL},
        {"{\"events\":[{\"type\":\"key_up\",\"key\":\"a\\u0000b\"}]}", "event 0: 'key' must not contain a NUL byte", NULL},
        {"{\"events\":[{\"type\":\"text\"}]}", "event 0: 'text' must be a string", NULL},
        {"{\"events\":[{\"type\":\"text\",\"text\":5}]}", "event 0: 'text' must be a string", NULL},
        {"{\"events\":[{\"type\":\"text\",\"text\":\"a\\u0000\"}]}", "event 0: 'text' must not contain a NUL byte", NULL},
        /* the second event is the bad one: the first is not delivered either */
        {"{\"events\":[{\"type\":\"pointer_move\",\"x\":1,\"y\":2},{\"type\":\"key_down\"}]}",
         "event 1: 'key' must be a non-empty string", NULL},
    };
    Rig r;
    scryport_config c = ext_config(NULL, dispatch_cb, 0);
    char *big;
    size_t i, n;

    reset_app();
    reset_dispatch();
    REQUIRE(rig_start(&r, &c));
    for (i = 0; i < sizeof cases / sizeof cases[0]; i++) {
        char want[200];

        g_case = (int)i;
        if (cases[i].field != NULL) {
            char what[100];
            snprintf(what, sizeof what, bad_int, cases[i].field);
            snprintf(want, sizeof want, "%s%s", cases[i].message, what);
        } else {
            snprintf(want, sizeof want, "%s", cases[i].message);
        }
        CHECK_ERROR(call(&r, "Input.dispatchEvent", cases[i].params), -32602, want);
        CHECK_INT(g_nrec, 0);
    }
    g_case = 0;

    /* 65 events */
    big = malloc(8000);
    REQUIRE(big != NULL);
    n = (size_t)snprintf(big, 8000, "{\"events\":[");
    for (i = 0; i < 65; i++) {
        n += (size_t)snprintf(big + n, 8000 - n, "%s{\"type\":\"pointer_move\",\"x\":0,\"y\":0}", i > 0 ? "," : "");
    }
    snprintf(big + n, 8000 - n, "]}");
    CHECK_ERROR(call(&r, "Input.dispatchEvent", big), -32602, "'events' must be an array of 1 to 64 events");
    CHECK_INT(g_nrec, 0);
    free(big);

    /* params that are not an object */
    CHECK_ERROR(call(&r, "Input.dispatchEvent", "[1]"), -32602, "params must be an object");
    CHECK_INT(g_nrec, 0);
    CHECK_HAS(call(&r, "Application.getInfo", NULL), "\"result\"");
    rig_stop(&r);
}

static void test_dispatch_stops_at_the_first_event_the_application_did_not_handle(void)
{
    Rig r;
    scryport_config c = ext_config(NULL, dispatch_cb, 0);
    const char *line;
    static const char events[] =
        "{\"events\":[{\"type\":\"pointer_move\",\"x\":1,\"y\":2},{\"type\":\"key_down\",\"key\":\"a\"},"
        "{\"type\":\"text\",\"text\":\"zz\"}]}";

    reset_app();
    reset_dispatch();
    REQUIRE(rig_start(&r, &c));
    g_fail_at = 1;
    line = call(&r, "Input.dispatchEvent", events);
    CHECK_HAS(line,
              "\"error\":{\"code\":-32000,\"message\":\"the application did not handle event 1 (key_down)\","
              "\"data\":{\"index\":1}}}");
    CHECK_INT(g_nrec, 2); /* the first was delivered, the third was not */
    CHECK_INT(g_rec[0].x, 1);

    reset_dispatch();
    g_fail_at = 0;
    line = call(&r, "Input.dispatchEvent", events);
    CHECK_HAS(line,
              "\"error\":{\"code\":-32000,\"message\":\"the application did not handle event 0 (pointer_move)\","
              "\"data\":{\"index\":0}}}");
    CHECK_INT(g_nrec, 1);

    reset_dispatch();
    line = call(&r, "Input.dispatchEvent", events);
    CHECK_HAS(line, "\"result\":{\"frame\":3,\"events\":3}}");
    CHECK_STR(g_rec[2].text, "zz");
    rig_stop(&r);
}

/* ---- the methods that are offered ---- */

static void test_the_new_methods_are_offered_only_when_configured(void)
{
    static const char head[] =
        "{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"protocol\":1,\"adapter\":{\"name\":\"scryport-c\","
        "\"version\":\"0.1.0\"},\"app\":{\"name\":\"demo\",\"version\":\"1.2.3\"},\"methods\":["
        "\"Application.getInfo\",\"Runtime.getState\",\"Scene.getTree\",\"Scene.getNode\","
        "\"Renderer.getMetrics\",\"Renderer.waitFrames\"";
    static const struct {
        int capture, dispatch, log;
        const char *tail;
        const char *hidden; /* a method that must not exist */
    } cases[] = {
        {1, 1, 1, ",\"Renderer.captureFrame\",\"Input.dispatchEvent\",\"Log.subscribe\"]}}", NULL},
        {1, 0, 0, ",\"Renderer.captureFrame\"]}}", "Input.dispatchEvent"},
        {0, 1, 0, ",\"Input.dispatchEvent\"]}}", "Renderer.captureFrame"},
        {0, 0, 1, ",\"Log.subscribe\"]}}", "Renderer.captureFrame"},
        {1, 0, 1, ",\"Renderer.captureFrame\",\"Log.subscribe\"]}}", "Input.dispatchEvent"},
        {0, 0, 0, "]}}", "Log.subscribe"},
    };
    unsigned i;

    for (i = 0; i < sizeof cases / sizeof cases[0]; i++) {
        Rig r;
        scryport_config c = ext_config(cases[i].capture ? cap_cb : NULL, cases[i].dispatch ? dispatch_cb : NULL,
                                       cases[i].log);
        char want[900];
        char msg[80];

        g_case = (int)i;
        reset_app();
        REQUIRE(rig_start(&r, &c));
        snprintf(want, sizeof want, "%s%s", head, cases[i].tail);
        CHECK_STR(call(&r, "Application.getInfo", NULL), want);
        if (cases[i].hidden != NULL) {
            snprintf(msg, sizeof msg, "method not found: %s", cases[i].hidden);
            CHECK_ERROR(call(&r, cases[i].hidden, "{}"), -32601, msg);
        }
        rig_stop(&r);
    }
    g_case = 0;
}

/* ---- the log ---- */

/* Sends Log.subscribe and polls once. The response (and the entries that followed it) wait in the rig. */
static void subscribe(Rig *r)
{
    char req[128];

    r->next_id++;
    snprintf(req, sizeof req, "{\"jsonrpc\":\"2.0\",\"id\":%d,\"method\":\"Log.subscribe\",\"params\":{}}", r->next_id);
    send_line(r, req);
    step(r);
}

/* Takes every line that arrived and then polls up to `polls` more times; returns the number of
 * Log.entryAdded lines and, in *with_dropped, how many of them carried `dropped`. */
static int collect_entries(Rig *r, int polls, int *with_dropped)
{
    int got = 0, k;

    *with_dropped = 0;
    for (k = 0; k <= polls; k++) {
        while (pop_line(r)) {
            if (strstr(r->line, "\"method\":\"Log.entryAdded\"") != NULL) {
                got++;
                if (strstr(r->line, "\"dropped\":") != NULL) {
                    (*with_dropped)++;
                }
            }
        }
        if (k < polls) {
            step(r);
        }
    }
    return got;
}

static void test_log_entries_wait_for_the_subscription_and_keep_their_order(void)
{
    Rig r;
    scryport_config c = ext_config(NULL, NULL, 1);

    reset_app();
    scryport_log(SCRYPORT_LOG_INFO, "before init"); /* no adapter yet: ignored */
    REQUIRE(rig_start(&r, &c));
    scryport_log(SCRYPORT_LOG_INFO, "first");
    step(&r); /* frame 1 */
    scryport_log(SCRYPORT_LOG_WARN, "second");
    scryport_log(SCRYPORT_LOG_ERROR, "third");
    scryport_log(SCRYPORT_LOG_DEBUG, "fourth");
    scryport_log(SCRYPORT_LOG_INFO, NULL); /* ignored */
    step(&r);                              /* frame 2: nothing is sent before the subscription */
    CHECK_INT(lines_waiting(&r), 0);

    subscribe(&r); /* frame 3 */
    REQUIRE(pop_line(&r));
    CHECK_STR(r.line, "{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"frame\":3}}");
    REQUIRE(pop_line(&r));
    CHECK_STR(r.line,
              "{\"jsonrpc\":\"2.0\",\"method\":\"Log.entryAdded\",\"params\":{\"frame\":0,\"level\":\"info\","
              "\"message\":\"first\"}}");
    REQUIRE(pop_line(&r));
    CHECK_STR(r.line,
              "{\"jsonrpc\":\"2.0\",\"method\":\"Log.entryAdded\",\"params\":{\"frame\":1,\"level\":\"warn\","
              "\"message\":\"second\"}}");
    REQUIRE(pop_line(&r));
    CHECK_STR(r.line,
              "{\"jsonrpc\":\"2.0\",\"method\":\"Log.entryAdded\",\"params\":{\"frame\":1,\"level\":\"error\","
              "\"message\":\"third\"}}");
    REQUIRE(pop_line(&r));
    CHECK_STR(r.line,
              "{\"jsonrpc\":\"2.0\",\"method\":\"Log.entryAdded\",\"params\":{\"frame\":1,\"level\":\"debug\","
              "\"message\":\"fourth\"}}");
    CHECK_INT(lines_waiting(&r), 0);

    /* a second subscription answers again and replays nothing */
    subscribe(&r); /* frame 4 */
    REQUIRE(pop_line(&r));
    CHECK_STR(r.line, "{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"frame\":4}}");
    CHECK_INT(lines_waiting(&r), 0);

    /* later entries go out in the next poll, with the frame of the call */
    scryport_log(SCRYPORT_LOG_INFO, "later \"quoted\"\n");
    CHECK_INT(lines_waiting(&r), 0);
    step(&r);
    REQUIRE(pop_line(&r));
    CHECK_STR(r.line,
              "{\"jsonrpc\":\"2.0\",\"method\":\"Log.entryAdded\",\"params\":{\"frame\":4,\"level\":\"info\","
              "\"message\":\"later \\\"quoted\\\"\\n\"}}");
    CHECK_INT(lines_waiting(&r), 0);
    rig_stop(&r);
}

static void test_log_entries_are_sent_256_per_poll(void)
{
    Rig r;
    scryport_config c = ext_config(NULL, NULL, 1);
    char msg[32];
    int i;

    reset_app();
    REQUIRE(rig_start(&r, &c));
    for (i = 0; i < 300; i++) {
        snprintf(msg, sizeof msg, "m%d", i);
        scryport_log(SCRYPORT_LOG_INFO, msg);
    }
    subscribe(&r);
    REQUIRE(pop_line(&r));
    CHECK_HAS(r.line, "\"result\":{\"frame\":1}}");
    CHECK_INT(lines_waiting(&r), 256);
    for (i = 0; i < 256; i++) {
        char want[48];
        g_case = i;
        REQUIRE(pop_line(&r));
        snprintf(want, sizeof want, "\"message\":\"m%d\"}}", i);
        CHECK_HAS(r.line, want);
    }
    g_case = 0;
    step(&r);
    CHECK_INT(lines_waiting(&r), 44);
    for (i = 256; i < 300; i++) {
        char want[48];
        g_case = i;
        REQUIRE(pop_line(&r));
        snprintf(want, sizeof want, "\"message\":\"m%d\"}}", i);
        CHECK_HAS(r.line, want);
    }
    g_case = 0;
    step(&r);
    CHECK_INT(lines_waiting(&r), 0);
    rig_stop(&r);
}

static void test_log_queue_holds_1000_and_counts_what_it_drops(void)
{
    Rig r;
    scryport_config c = ext_config(NULL, NULL, 1);
    int i, dropped_lines;

    reset_app();
    REQUIRE(rig_start(&r, &c));
    for (i = 0; i < 1005; i++) {
        scryport_log(SCRYPORT_LOG_INFO, "x");
    }
    subscribe(&r);
    CHECK_INT(collect_entries(&r, 6, &dropped_lines), 1000);
    CHECK_INT(dropped_lines, 0); /* nothing is said about the 5 until another entry is queued */

    scryport_log(SCRYPORT_LOG_WARN, "after");
    scryport_log(SCRYPORT_LOG_WARN, "after 2");
    step(&r);
    REQUIRE(pop_line(&r));
    CHECK_HAS(r.line, "\"level\":\"warn\",\"message\":\"after\",\"dropped\":5}}");
    REQUIRE(pop_line(&r));
    CHECK_HAS(r.line, "\"message\":\"after 2\"}}"); /* the count is sent once */

    /* the same while subscribed: 1,200 in one frame keep 1,000 */
    for (i = 0; i < 1200; i++) {
        scryport_log(SCRYPORT_LOG_INFO, "y");
    }
    CHECK_INT(collect_entries(&r, 6, &dropped_lines), 1000);
    CHECK_INT(dropped_lines, 0);
    scryport_log(SCRYPORT_LOG_INFO, "z");
    step(&r);
    REQUIRE(pop_line(&r));
    CHECK_HAS(r.line, "\"message\":\"z\",\"dropped\":200}}");
    rig_stop(&r);
}

static void test_log_messages_are_cut_and_cleaned(void)
{
    Rig r;
    scryport_config c = ext_config(NULL, NULL, 1);
    char *big, *want;
    size_t i;

    reset_app();
    REQUIRE(rig_start(&r, &c));
    subscribe(&r);
    REQUIRE(pop_line(&r));

    /* 70,000 ASCII bytes are cut to 65,536 plus U+2026 */
    big = malloc(70100);
    want = malloc(70100);
    REQUIRE(big != NULL && want != NULL);
    memset(big, 'a', 70000);
    big[70000] = '\0';
    scryport_log(SCRYPORT_LOG_INFO, big);
    step(&r);
    REQUIRE(pop_line(&r));
    memcpy(want, "\"message\":\"", 11);
    memset(want + 11, 'a', 65536);
    strcpy(want + 11 + 65536, "\xE2\x80\xA6\"}}");
    CHECK_HAS(r.line, want);
    CHECK_INT(strlen(r.line), strlen("{\"jsonrpc\":\"2.0\",\"method\":\"Log.entryAdded\",\"params\":{\"frame\":1,\"level\":\"info\",") +
                                  strlen(want));

    /* exactly 65,536 bytes stay whole */
    big[65536] = '\0';
    scryport_log(SCRYPORT_LOG_INFO, big);
    step(&r);
    REQUIRE(pop_line(&r));
    strcpy(want + 11 + 65536, "\"}}");
    CHECK_HAS(r.line, want);

    /* three-byte characters: 65,536 = 21,845 * 3 + 1, so the cut falls inside a character and goes back */
    for (i = 0; i < 23334; i++) {
        memcpy(big + i * 3, "\xE3\x81\x82", 3);
    }
    big[23334 * 3] = '\0';
    scryport_log(SCRYPORT_LOG_INFO, big);
    step(&r);
    REQUIRE(pop_line(&r));
    memcpy(want, "\"message\":\"", 11);
    for (i = 0; i < 21845; i++) {
        memcpy(want + 11 + i * 3, "\xE3\x81\x82", 3);
    }
    strcpy(want + 11 + 21845 * 3, "\xE2\x80\xA6\"}}");
    CHECK_HAS(r.line, want);
    free(big);
    free(want);

    /* a character that ends exactly at the limit is kept */
    {
        char *m = malloc(65536 + 8);
        char *w = malloc(65536 + 64);
        REQUIRE(m != NULL && w != NULL);
        memset(m, 'b', 65534);
        memcpy(m + 65534, "\xC3\xA9", 2); /* two bytes ending at 65,536 */
        memcpy(m + 65536, "tail", 5);
        scryport_log(SCRYPORT_LOG_INFO, m);
        step(&r);
        REQUIRE(pop_line(&r));
        memcpy(w, "\"message\":\"", 11);
        memset(w + 11, 'b', 65534);
        strcpy(w + 11 + 65534, "\xC3\xA9\xE2\x80\xA6\"}}");
        CHECK_HAS(r.line, w);
        free(m);
        free(w);
    }

    /* a run of stray continuation bytes is cut after at most 3 bytes of backing up, not erased */
    {
        char *m = malloc(70001);
        REQUIRE(m != NULL);
        memset(m, 0x80, 70000);
        m[70000] = '\0';
        scryport_log(SCRYPORT_LOG_INFO, m);
        step(&r);
        REQUIRE(pop_line(&r));
        CHECK(strlen(r.line) > 3 * 65000);
        CHECK_HAS(r.line, "\xEF\xBF\xBD\xE2\x80\xA6\"}}");
        free(m);
    }

    /* invalid UTF-8 becomes U+FFFD, a level out of range is info */
    scryport_log(9, "a\xFF\xC3z");
    scryport_log(-1, "neg");
    step(&r);
    REQUIRE(pop_line(&r));
    CHECK_HAS(r.line, "\"level\":\"info\",\"message\":\"a\xEF\xBF\xBD\xEF\xBF\xBDz\"}}");
    REQUIRE(pop_line(&r));
    CHECK_HAS(r.line, "\"level\":\"info\",\"message\":\"neg\"}}");

    /* an empty message is an entry */
    scryport_log(SCRYPORT_LOG_INFO, "");
    step(&r);
    REQUIRE(pop_line(&r));
    CHECK_HAS(r.line, "\"message\":\"\"}}");
    rig_stop(&r);
}

static void test_log_is_a_no_op_when_it_is_not_configured_or_not_connected(void)
{
    Rig r;
    scryport_config off = ext_config(NULL, NULL, 0);
    scryport_config on = ext_config(NULL, NULL, 1);

    reset_app();
    /* config.log == 0: no Log.subscribe, and scryport_log() keeps nothing */
    REQUIRE(rig_start(&r, &off));
    scryport_log(SCRYPORT_LOG_INFO, "ignored");
    CHECK_ERROR(call(&r, "Log.subscribe", "{}"), -32601, "method not found: Log.subscribe");
    step(&r);
    CHECK_INT(lines_waiting(&r), 0);
    rig_stop(&r);

    /* not started by scryport: nothing is connected, nothing is collected */
    unsetenv(ENV_SOCKET);
    scryport_init(&on);
    scryport_log(SCRYPORT_LOG_INFO, "nobody listens");
    scryport_poll();
    scryport_log(SCRYPORT_LOG_INFO, "still nobody");
    scryport_shutdown();
    scryport_log(SCRYPORT_LOG_INFO, "after shutdown");

    /* a lost connection frees the queue and later entries are ignored */
    REQUIRE(rig_start(&r, &on));
    scryport_log(SCRYPORT_LOG_INFO, "queued");
    scryport_log(SCRYPORT_LOG_INFO, "queued 2");
    close(r.cfd);
    r.cfd = -1;
    scryport_poll();
    CHECK_INT(find_adapter_fd(&r), -1);
    scryport_log(SCRYPORT_LOG_INFO, "after the loss");
    scryport_poll();
    scryport_shutdown();
    rig_stop(&r);
}

static void test_log_waits_while_a_megabyte_is_unsent(void)
{
    enum { COUNT = 120, SIZE = 65000 };
    Rig r;
    scryport_config c = ext_config(NULL, NULL, 1);
    char *msg;
    int i, k;

    reset_app();
    msg = malloc(SIZE + 1);
    REQUIRE(msg != NULL);
    REQUIRE(rig_start(&r, &c));
    for (i = 0; i < COUNT; i++) {
        memset(msg, 'x', SIZE);
        msg[SIZE] = '\0';
        snprintf(msg, 16, "%d:", i); /* the index leads the message */
        msg[strlen(msg)] = 'x';
        scryport_log(SCRYPORT_LOG_INFO, msg);
    }
    send_line(&r, "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"Log.subscribe\",\"params\":{}}");
    /* nobody reads: the adapter stops adding entries once a megabyte is waiting */
    for (k = 0; k < 20; k++) {
        scryport_poll();
    }
    drain(&r);
    CHECK(lines_waiting(&r) >= 2);
    CHECK(lines_waiting(&r) < COUNT + 1);

    /* a reader gets all of them, in order, and the connection survives */
    for (k = 0; k < 3000 && lines_waiting(&r) < COUNT + 1 && !r.eof; k++) {
        step(&r);
    }
    CHECK(!r.eof);
    CHECK_INT(lines_waiting(&r), COUNT + 1);
    REQUIRE(pop_line(&r));
    CHECK_HAS(r.line, "\"id\":1,\"result\":{\"frame\":");
    for (i = 0; i < COUNT; i++) {
        char want[48];
        g_case = i;
        REQUIRE(pop_line(&r));
        snprintf(want, sizeof want, "\"message\":\"%d:x", i);
        CHECK_HAS(r.line, want);
    }
    g_case = 0;
    free(msg);
    rig_stop(&r);
}

static void test_a_callback_can_log(void)
{
    Rig r;
    scryport_config c = ext_config(NULL, dispatch_cb, 1);

    reset_app();
    reset_dispatch();
    g_dispatch_logs = 1;
    REQUIRE(rig_start(&r, &c));
    subscribe(&r);
    REQUIRE(pop_line(&r));
    send_line(&r, "{\"jsonrpc\":\"2.0\",\"id\":9,\"method\":\"Input.dispatchEvent\",\"params\":{\"events\":["
                  "{\"type\":\"pointer_move\",\"x\":1,\"y\":1},{\"type\":\"key_down\",\"key\":\"a\"}]}}");
    step(&r); /* frame 2 */
    REQUIRE(pop_line(&r));
    CHECK_STR(r.line, "{\"jsonrpc\":\"2.0\",\"id\":9,\"result\":{\"frame\":2,\"events\":2}}");
    REQUIRE(pop_line(&r));
    CHECK_STR(r.line,
              "{\"jsonrpc\":\"2.0\",\"method\":\"Log.entryAdded\",\"params\":{\"frame\":2,\"level\":\"info\","
              "\"message\":\"dispatched\"}}");
    REQUIRE(pop_line(&r));
    CHECK_HAS(r.line, "\"message\":\"dispatched\"}}");
    CHECK_INT(lines_waiting(&r), 0);
    rig_stop(&r);
}

typedef struct Test {
    const char *name;
    void (*fn)(void);
} Test;

#define TEST(f) {#f, f}

int main(void)
{
    static const Test tests[] = {
        TEST(test_handshake_lists_the_implemented_methods),
        TEST(test_tree_without_filters_is_preorder_with_parents),
        TEST(test_tree_depth_without_root_counts_top_level_as_one),
        TEST(test_tree_root_is_included_at_depth_zero),
        TEST(test_tree_filters_do_not_prune_and_keep_original_parents),
        TEST(test_tree_limit_truncates_after_filtering),
        TEST(test_tree_param_errors),
        TEST(test_node_lookup),
        TEST(test_scene_walk_is_cut_short),
        TEST(test_props_are_written_only_for_returned_nodes),
        TEST(test_props_misuse_fails_the_request),
        TEST(test_node_values_are_encoded_when_node_is_called),
        TEST(test_state_and_metrics),
        TEST(test_metrics_before_two_polls_are_zero),
        TEST(test_wait_frames_counts_polls_after_the_reading_poll),
        TEST(test_wait_frames_may_answer_after_later_requests),
        TEST(test_wait_frames_bounds),
        TEST(test_malformed_lines_get_standard_errors),
        TEST(test_lines_are_reassembled_across_reads),
        TEST(test_a_line_over_the_cap_ends_the_connection),
        TEST(test_a_response_over_the_cap_becomes_an_error_and_keeps_the_connection),
        TEST(test_connection_loss_makes_the_adapter_inert),
        TEST(test_the_adapter_stays_off_without_the_environment_variable),
        TEST(test_init_twice_and_shutdown_are_safe),
        TEST(test_callbacks_cannot_reenter_the_adapter),
        TEST(test_unsent_bytes_are_kept_for_the_next_poll),
        TEST(test_the_socket_is_non_blocking_and_close_on_exec),
        TEST(test_writer_misuse_fails_the_request),
        TEST(test_the_writer_accepts_valid_use),
        TEST(test_numbers_do_not_depend_on_the_locale),
        TEST(test_raw_numbers_outside_the_double_range_fail_the_request),
        TEST(test_raw_number_check_does_not_depend_on_the_locale),
        TEST(test_error_messages_cap_the_echoed_request_text),
        TEST(test_the_new_methods_are_offered_only_when_configured),
        TEST(test_capture_writes_the_pixels_top_row_first),
        TEST(test_capture_never_writes_to_an_existing_file_or_a_symlink),
        TEST(test_capture_failures_are_errors_and_leave_no_file),
        TEST(test_capture_path_must_be_a_string),
        TEST(test_dispatch_delivers_the_events_in_order),
        TEST(test_dispatch_rejects_a_malformed_request_without_delivering_anything),
        TEST(test_dispatch_stops_at_the_first_event_the_application_did_not_handle),
        TEST(test_log_entries_wait_for_the_subscription_and_keep_their_order),
        TEST(test_log_entries_are_sent_256_per_poll),
        TEST(test_log_queue_holds_1000_and_counts_what_it_drops),
        TEST(test_log_messages_are_cut_and_cleaned),
        TEST(test_log_is_a_no_op_when_it_is_not_configured_or_not_connected),
        TEST(test_log_waits_while_a_megabyte_is_unsent),
        TEST(test_a_callback_can_log),
    };
    unsigned i;
    int before;

    for (i = 0; i < sizeof tests / sizeof tests[0]; i++) {
        g_test = tests[i].name;
        g_case = 0;
        before = g_failures;
        tests[i].fn();
        if (g_failures != before) {
            fprintf(stderr, "  %s failed\n", tests[i].name);
        }
    }
    if (g_failures != 0) {
        fprintf(stderr, "scryport_test: %d of %d checks failed\n", g_failures, g_checks);
        return 1;
    }
    printf("scryport_test: %u tests passed (%d checks)\n", (unsigned)(sizeof tests / sizeof tests[0]), g_checks);
    return 0;
}

#endif /* SCRYPORT_TEST_DISABLED */
