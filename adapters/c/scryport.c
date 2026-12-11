/*
 * The scryport Debug Adapter for C and C++ applications (Debug Protocol 1, doc/debug-protocol.md).
 * The public API is documented in scryport.h; doc/phase4.md section 6 is the specification. The
 * behaviour is that of the Odin adapter (adapters/odin/scryport).
 *
 * C11 and POSIX.1-2008, libc only. No threads, no locks: the callbacks run inside scryport_poll() on
 * the calling thread. Memory comes from malloc/realloc/free only, and the application's memory is
 * never touched except through the callbacks. Everything but the public API is static.
 *
 * Compiled with -DSCRYPORT_ADAPTER=0 every function is an empty one and no socket code (and not the
 * name of the environment variable) is left in the object file.
 */
#define _POSIX_C_SOURCE 200809L

/* Some toolchains (the Nix compiler wrapper) define _FORTIFY_SOURCE for every compilation, and glibc
 * turns that into a #warning, an error under -Werror, when the code is built without optimization. */
#if defined(_FORTIFY_SOURCE) && !defined(__OPTIMIZE__)
#undef _FORTIFY_SOURCE
#endif

#include "scryport.h"

#ifndef SCRYPORT_ADAPTER
#define SCRYPORT_ADAPTER 1
#endif

#if !SCRYPORT_ADAPTER

/* ---- the adapter compiled out ------------------------------------------------------------------ */

void scryport_init(const scryport_config *config)
{
    (void)config;
}

void scryport_poll(void) {}

void scryport_shutdown(void) {}

int scryport_frame_rgba(scryport_frame *frame, int32_t width, int32_t height, ptrdiff_t stride,
                        const void *pixels)
{
    (void)frame;
    (void)width;
    (void)height;
    (void)stride;
    (void)pixels;
    return -1;
}

void scryport_log(int level, const char *message)
{
    (void)level;
    (void)message;
}

int scryport_node(scryport_scene *scene, const char *id, const char *type, const char *label,
                  int visible, const scryport_rect *bounds, int children)
{
    (void)scene;
    (void)id;
    (void)type;
    (void)label;
    (void)visible;
    (void)bounds;
    (void)children;
    return 0;
}

scryport_json *scryport_node_props(scryport_scene *scene)
{
    (void)scene;
    return NULL;
}

void scryport_begin_children(scryport_scene *scene)
{
    (void)scene;
}

void scryport_end_children(scryport_scene *scene)
{
    (void)scene;
}

int scryport_skip_children(scryport_scene *scene)
{
    (void)scene;
    return 1;
}

void scryport_json_object_begin(scryport_json *w)
{
    (void)w;
}

void scryport_json_object_end(scryport_json *w)
{
    (void)w;
}

void scryport_json_array_begin(scryport_json *w)
{
    (void)w;
}

void scryport_json_array_end(scryport_json *w)
{
    (void)w;
}

void scryport_json_key(scryport_json *w, const char *key)
{
    (void)w;
    (void)key;
}

void scryport_json_string(scryport_json *w, const char *value)
{
    (void)w;
    (void)value;
}

void scryport_json_int(scryport_json *w, int64_t value)
{
    (void)w;
    (void)value;
}

void scryport_json_uint(scryport_json *w, uint64_t value)
{
    (void)w;
    (void)value;
}

void scryport_json_double(scryport_json *w, double value)
{
    (void)w;
    (void)value;
}

void scryport_json_bool(scryport_json *w, int value)
{
    (void)w;
    (void)value;
}

void scryport_json_null(scryport_json *w)
{
    (void)w;
}

void scryport_json_raw(scryport_json *w, const char *json, size_t length)
{
    (void)w;
    (void)json;
    (void)length;
}

#else /* SCRYPORT_ADAPTER */

#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <locale.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <time.h>
#include <unistd.h>

/* Writing to a peer that went away must never raise SIGPIPE in the application (Debug Protocol
 * section 9, rule 4): either every send() says MSG_NOSIGNAL, or the socket itself is set to
 * SO_NOSIGPIPE (BSD, macOS). With neither there is no way to keep the promise. */
#ifndef MSG_NOSIGNAL
#ifdef SO_NOSIGPIPE
#define SEND_FLAGS 0
#define SOCKET_NOSIGPIPE 1
#else
#error "scryport: neither MSG_NOSIGNAL nor SO_NOSIGPIPE is available"
#endif
#else
#define SEND_FLAGS MSG_NOSIGNAL
#endif

/* The most of the request text that an error message echoes. */
#define MAX_ECHO 256

#define ENV_SOCKET "SCRYPORT_DEBUG_SOCKET"

/* Limits, as in doc/debug-protocol.md. */
#define MAX_LINE ((size_t)16 * 1024 * 1024)          /* the longest message accepted or sent */
#define MAX_WRITE_BACKLOG ((size_t)64 * 1024 * 1024) /* unsent bytes after which the connection is given up */
#define MAX_READ_PER_POLL ((size_t)1024 * 1024)      /* so a flooding peer cannot hold the frame */
#define READ_CHUNK ((size_t)64 * 1024)
#define METRIC_WINDOW 60
#define MAX_NESTING 64
#define MAX_WAIT_FRAMES 600

/* Phase 5 limits (doc/phase5.md sections 6.3 to 6.5). */
#define MAX_FRAME_PIXELS ((uint64_t)1 << 26)        /* width * height of a captured frame */
#define MAX_LOG_QUEUE 1000                          /* entries waiting to be sent */
#define MAX_LOGS_PER_POLL 256                       /* entries sent by one poll */
#define LOG_BACKLOG_LIMIT ((size_t)1024 * 1024)     /* no entry is sent while this much is unsent */
#define MAX_LOG_MESSAGE ((size_t)65536)             /* bytes of a message, before the U+2026 */
#define MAX_EVENTS 64                               /* events of one Input.dispatchEvent */

#define PROTOCOL_VERSION 1

#define ERR_PARSE (-32700)
#define ERR_INVALID_REQUEST (-32600)
#define ERR_METHOD_NOT_FOUND (-32601)
#define ERR_INVALID_PARAMS (-32602)
#define ERR_INTERNAL (-32603)
#define ERR_APP_FAILED (-32000)
#define ERR_NODE_NOT_FOUND (-32001)

#define RESULT_TOO_LARGE "result exceeds the 16 MiB message limit"

#define NONE ((size_t)-1)

/* ==== growable buffer =========================================================================== */

typedef struct Buf {
    char *p;
    size_t len, cap;
    int failed; /* out of memory: sticky, later writes do nothing */
} Buf;

static int buf_reserve(Buf *b, size_t extra)
{
    size_t need, cap;
    char *np;

    if (b->failed) {
        return 0;
    }
    if (extra > SIZE_MAX / 4 - b->len) {
        b->failed = 1;
        return 0;
    }
    need = b->len + extra;
    if (need <= b->cap) {
        return 1;
    }
    cap = b->cap != 0 ? b->cap : 256;
    while (cap < need) {
        cap *= 2;
    }
    np = realloc(b->p, cap);
    if (np == NULL) {
        b->failed = 1;
        return 0;
    }
    b->p = np;
    b->cap = cap;
    return 1;
}

static void buf_put(Buf *b, const void *data, size_t n)
{
    if (n == 0 || !buf_reserve(b, n)) {
        return;
    }
    memcpy(b->p + b->len, data, n);
    b->len += n;
}

static void buf_putc(Buf *b, char c)
{
    if (buf_reserve(b, 1)) {
        b->p[b->len++] = c;
    }
}

static void buf_puts(Buf *b, const char *s)
{
    buf_put(b, s, strlen(s));
}

static void buf_u64(Buf *b, uint64_t v)
{
    char t[32];
    (void)snprintf(t, sizeof t, "%" PRIu64, v);
    buf_puts(b, t);
}

static void buf_i64(Buf *b, int64_t v)
{
    char t[32];
    (void)snprintf(t, sizeof t, "%" PRId64, v);
    buf_puts(b, t);
}

static void buf_free(Buf *b)
{
    free(b->p);
    memset(b, 0, sizeof *b);
}

static int mem_eq(const char *a, size_t an, const char *b, size_t bn)
{
    return an == bn && (an == 0 || memcmp(a, b, an) == 0);
}

static int mem_contains(const char *hay, size_t hn, const char *needle, size_t nn)
{
    size_t i;

    if (nn == 0) {
        return 1;
    }
    if (hn < nn) {
        return 0;
    }
    for (i = 0; i + nn <= hn; i++) {
        if (hay[i] == needle[0] && memcmp(hay + i, needle, nn) == 0) {
            return 1;
        }
    }
    return 0;
}

/* ==== UTF-8 and number text ===================================================================== */

/* Decodes one well-formed UTF-8 sequence at s (n > 0 bytes available): returns its width, or 0 when
 * the bytes are not well-formed (overlong, surrogate, beyond U+10FFFF, truncated). */
static size_t utf8_decode(const unsigned char *s, size_t n, uint32_t *cp)
{
    unsigned char c = s[0];
    unsigned char lo, hi;

    if (c < 0x80) {
        *cp = c;
        return 1;
    }
    if (c >= 0xC2 && c <= 0xDF) {
        if (n >= 2 && (s[1] & 0xC0) == 0x80) {
            *cp = ((uint32_t)(c & 0x1F) << 6) | (uint32_t)(s[1] & 0x3F);
            return 2;
        }
        return 0;
    }
    if (c >= 0xE0 && c <= 0xEF) {
        lo = c == 0xE0 ? 0xA0 : 0x80;
        hi = c == 0xED ? 0x9F : 0xBF;
        if (n < 3 || s[1] < lo || s[1] > hi || (s[2] & 0xC0) != 0x80) {
            return 0;
        }
        *cp = ((uint32_t)(c & 0x0F) << 12) | ((uint32_t)(s[1] & 0x3F) << 6) | (uint32_t)(s[2] & 0x3F);
        return 3;
    }
    if (c >= 0xF0 && c <= 0xF4) {
        lo = c == 0xF0 ? 0x90 : 0x80;
        hi = c == 0xF4 ? 0x8F : 0xBF;
        if (n < 4 || s[1] < lo || s[1] > hi || (s[2] & 0xC0) != 0x80 || (s[3] & 0xC0) != 0x80) {
            return 0;
        }
        *cp = ((uint32_t)(c & 0x07) << 18) | ((uint32_t)(s[1] & 0x3F) << 12) |
              ((uint32_t)(s[2] & 0x3F) << 6) | (uint32_t)(s[3] & 0x3F);
        return 4;
    }
    return 0;
}

static void put_utf8(Buf *b, uint32_t cp)
{
    if (cp < 0x80) {
        buf_putc(b, (char)cp);
    } else if (cp < 0x800) {
        buf_putc(b, (char)(0xC0 | (cp >> 6)));
        buf_putc(b, (char)(0x80 | (cp & 0x3F)));
    } else if (cp < 0x10000) {
        buf_putc(b, (char)(0xE0 | (cp >> 12)));
        buf_putc(b, (char)(0x80 | ((cp >> 6) & 0x3F)));
        buf_putc(b, (char)(0x80 | (cp & 0x3F)));
    } else {
        buf_putc(b, (char)(0xF0 | (cp >> 18)));
        buf_putc(b, (char)(0x80 | ((cp >> 12) & 0x3F)));
        buf_putc(b, (char)(0x80 | ((cp >> 6) & 0x3F)));
        buf_putc(b, (char)(0x80 | (cp & 0x3F)));
    }
}

/* snprintf formats numbers with the decimal separator of LC_NUMERIC (an application may call
 * setlocale). JSON always uses '.', so replace whatever the locale printed. */
static void fix_decimal(char *s)
{
    const struct lconv *lc = localeconv();
    const char *dp = (lc != NULL && lc->decimal_point != NULL) ? lc->decimal_point : ".";
    size_t n = strlen(dp);
    char *p;

    if (n == 0 || (n == 1 && dp[0] == '.')) {
        return;
    }
    p = strstr(s, dp);
    if (p != NULL) {
        *p = '.';
        memmove(p + 1, p + n, strlen(p + n) + 1);
    }
}

/* A double with 17 significant digits (it round-trips). The caller has checked it is finite. */
static void put_double_g17(Buf *b, double v)
{
    char t[64];
    (void)snprintf(t, sizeof t, "%.17g", v);
    fix_decimal(t);
    buf_puts(b, t);
}

/* A finite number of milliseconds (or a rate) with 2 decimals; anything else is written as 0. */
static void put_fixed2(Buf *b, double v)
{
    char t[64];
    if (!isfinite(v) || v > 1e15 || v < -1e15) {
        v = 0;
    }
    (void)snprintf(t, sizeof t, "%.2f", v);
    fix_decimal(t);
    buf_puts(b, t);
}

/* A JSON string literal for n bytes. Invalid UTF-8 is replaced with U+FFFD, byte by byte, so the line
 * stays valid JSON. */
static void put_json_string(Buf *b, const char *s, size_t n)
{
    static const char hex[] = "0123456789abcdef";
    size_t i = 0;

    buf_putc(b, '"');
    while (i < n) {
        size_t j = i;
        unsigned char c;
        uint32_t cp;
        size_t w;

        while (j < n) {
            c = (unsigned char)s[j];
            if (c < 0x20 || c == 0x7f || c == '"' || c == '\\' || c >= 0x80) {
                break;
            }
            j++;
        }
        if (j > i) {
            buf_put(b, s + i, j - i);
            i = j;
            if (i >= n) {
                break;
            }
        }
        c = (unsigned char)s[i];
        if (c == '"') {
            buf_puts(b, "\\\"");
        } else if (c == '\\') {
            buf_puts(b, "\\\\");
        } else if (c == '\n') {
            buf_puts(b, "\\n");
        } else if (c == '\r') {
            buf_puts(b, "\\r");
        } else if (c == '\t') {
            buf_puts(b, "\\t");
        } else if (c < 0x20 || c == 0x7f) {
            buf_puts(b, "\\u00");
            buf_putc(b, hex[c >> 4]);
            buf_putc(b, hex[c & 15]);
        } else {
            w = utf8_decode((const unsigned char *)s + i, n - i, &cp);
            if (w == 0) {
                buf_puts(b, "\xEF\xBF\xBD");
                i += 1;
            } else {
                buf_put(b, s + i, w);
                i += w;
            }
            continue;
        }
        i++;
    }
    buf_putc(b, '"');
}

/* ==== the request parser ========================================================================
 * A recursive-descent JSON parser over one line. The values are kept in a flat array (a tree of
 * indices); decoded strings live in a pool and are referred to by offset, so growing either array
 * never leaves a dangling pointer. Numbers keep their text. */

enum { J_NULL, J_BOOL, J_NUM, J_STR, J_ARR, J_OBJ };
enum { P_OK, P_SYNTAX, P_DEEP, P_NOMEM };

typedef struct JVal {
    unsigned char kind;
    unsigned char flag;               /* J_BOOL: the value; J_NUM: an integer without fraction or exponent */
    size_t a, b;                      /* J_STR: pool offset and length; J_NUM: offset and length in the line */
    size_t first, last, next, count;  /* children (J_ARR, J_OBJ) and the sibling chain */
    size_t key_off, key_len;          /* the member name, for the children of an object */
} JVal;

typedef struct Doc {
    const char *s;
    size_t n, pos;
    JVal *v;
    size_t nv, cap;
    Buf pool;
    int maxdepth;
} Doc;

static void doc_free(Doc *d)
{
    free(d->v);
    buf_free(&d->pool);
    memset(d, 0, sizeof *d);
}

static int doc_new(Doc *d, int kind, size_t *idx)
{
    JVal *j;

    if (d->nv == d->cap) {
        size_t nc = d->cap != 0 ? d->cap * 2 : 16;
        JVal *nv = realloc(d->v, nc * sizeof *nv);
        if (nv == NULL) {
            return P_NOMEM;
        }
        d->v = nv;
        d->cap = nc;
    }
    j = &d->v[d->nv];
    memset(j, 0, sizeof *j);
    j->kind = (unsigned char)kind;
    j->first = j->last = j->next = NONE;
    *idx = d->nv++;
    return P_OK;
}

static void doc_link(Doc *d, size_t parent, size_t child)
{
    if (d->v[parent].first == NONE) {
        d->v[parent].first = child;
    } else {
        d->v[d->v[parent].last].next = child;
    }
    d->v[parent].last = child;
    d->v[parent].count++;
}

static void skip_ws(Doc *d)
{
    while (d->pos < d->n) {
        char c = d->s[d->pos];
        if (c != ' ' && c != '\t' && c != '\n' && c != '\r') {
            break;
        }
        d->pos++;
    }
}

static int hex4(Doc *d, uint32_t *out)
{
    uint32_t v = 0;
    int i;

    if (d->n - d->pos < 4) {
        return 0;
    }
    for (i = 0; i < 4; i++) {
        char c = d->s[d->pos + (size_t)i];
        v <<= 4;
        if (c >= '0' && c <= '9') {
            v |= (uint32_t)(c - '0');
        } else if (c >= 'a' && c <= 'f') {
            v |= (uint32_t)(c - 'a' + 10);
        } else if (c >= 'A' && c <= 'F') {
            v |= (uint32_t)(c - 'A' + 10);
        } else {
            return 0;
        }
    }
    d->pos += 4;
    *out = v;
    return 1;
}

/* d->s[d->pos] is the opening quote. Decodes the string into the pool. */
static int parse_string(Doc *d, size_t *off, size_t *len)
{
    size_t start = d->pool.len;

    d->pos++;
    for (;;) {
        unsigned char c;

        if (d->pos >= d->n) {
            return P_SYNTAX;
        }
        c = (unsigned char)d->s[d->pos];
        if (c == '"') {
            d->pos++;
            break;
        }
        if (c < 0x20) {
            return P_SYNTAX;
        }
        if (c == '\\') {
            char e;
            d->pos++;
            if (d->pos >= d->n) {
                return P_SYNTAX;
            }
            e = d->s[d->pos++];
            switch (e) {
            case '"':
                buf_putc(&d->pool, '"');
                break;
            case '\\':
                buf_putc(&d->pool, '\\');
                break;
            case '/':
                buf_putc(&d->pool, '/');
                break;
            case 'b':
                buf_putc(&d->pool, '\b');
                break;
            case 'f':
                buf_putc(&d->pool, '\f');
                break;
            case 'n':
                buf_putc(&d->pool, '\n');
                break;
            case 'r':
                buf_putc(&d->pool, '\r');
                break;
            case 't':
                buf_putc(&d->pool, '\t');
                break;
            case 'u': {
                uint32_t cp;
                if (!hex4(d, &cp)) {
                    return P_SYNTAX;
                }
                if (cp >= 0xD800 && cp <= 0xDBFF) {
                    uint32_t lo;
                    if (d->n - d->pos < 2 || d->s[d->pos] != '\\' || d->s[d->pos + 1] != 'u') {
                        return P_SYNTAX;
                    }
                    d->pos += 2;
                    if (!hex4(d, &lo) || lo < 0xDC00 || lo > 0xDFFF) {
                        return P_SYNTAX;
                    }
                    cp = 0x10000 + ((cp - 0xD800) << 10) + (lo - 0xDC00);
                } else if (cp >= 0xDC00 && cp <= 0xDFFF) {
                    return P_SYNTAX;
                }
                put_utf8(&d->pool, cp);
                break;
            }
            default:
                return P_SYNTAX;
            }
            continue;
        }
        if (c < 0x80) {
            buf_putc(&d->pool, (char)c);
            d->pos++;
        } else {
            uint32_t cp;
            size_t w = utf8_decode((const unsigned char *)d->s + d->pos, d->n - d->pos, &cp);
            if (w == 0) {
                return P_SYNTAX;
            }
            buf_put(&d->pool, d->s + d->pos, w);
            d->pos += w;
        }
    }
    if (d->pool.failed) {
        return P_NOMEM;
    }
    *off = start;
    *len = d->pool.len - start;
    return P_OK;
}

static int is_digit(char c)
{
    return c >= '0' && c <= '9';
}

static int parse_number(Doc *d, size_t *out)
{
    size_t start = d->pos;
    int is_int = 1;
    int rc = doc_new(d, J_NUM, out);

    if (rc != P_OK) {
        return rc;
    }
    if (d->s[d->pos] == '-') {
        d->pos++;
    }
    if (d->pos >= d->n) {
        return P_SYNTAX;
    }
    if (d->s[d->pos] == '0') {
        d->pos++;
    } else if (d->s[d->pos] >= '1' && d->s[d->pos] <= '9') {
        while (d->pos < d->n && is_digit(d->s[d->pos])) {
            d->pos++;
        }
    } else {
        return P_SYNTAX;
    }
    if (d->pos < d->n && d->s[d->pos] == '.') {
        is_int = 0;
        d->pos++;
        if (d->pos >= d->n || !is_digit(d->s[d->pos])) {
            return P_SYNTAX;
        }
        while (d->pos < d->n && is_digit(d->s[d->pos])) {
            d->pos++;
        }
    }
    if (d->pos < d->n && (d->s[d->pos] == 'e' || d->s[d->pos] == 'E')) {
        is_int = 0;
        d->pos++;
        if (d->pos < d->n && (d->s[d->pos] == '+' || d->s[d->pos] == '-')) {
            d->pos++;
        }
        if (d->pos >= d->n || !is_digit(d->s[d->pos])) {
            return P_SYNTAX;
        }
        while (d->pos < d->n && is_digit(d->s[d->pos])) {
            d->pos++;
        }
    }
    d->v[*out].a = start;
    d->v[*out].b = d->pos - start;
    d->v[*out].flag = (unsigned char)is_int;
    return P_OK;
}

static int parse_value(Doc *d, int depth, size_t *out);

/* Whether the JSON number token (grammar already checked) is too large for a double. Underflow
 * (1e-400) is not an overflow: it becomes 0 or a denormal, as in the supervisor's parser. The
 * decimal exponent of the leading digit decides all but the values between 1e308 and 1e309, which
 * strtod decides under the "C" locale, so an application's setlocale does not matter. */
static int number_overflows(const char *s, size_t n)
{
    size_t i = 0, int_digits = 0, zeros_after_point = 0;
    long exp10 = 0;
    int exp_neg = 0, seen_nonzero = 0, in_frac = 0;
    long mag;

    if (i < n && s[i] == '-') {
        i++;
    }
    for (; i < n && s[i] != 'e' && s[i] != 'E'; i++) {
        if (s[i] == '.') {
            in_frac = 1;
        } else if (!seen_nonzero && s[i] == '0') {
            if (in_frac) {
                zeros_after_point++;
            }
        } else {
            seen_nonzero = 1;
            if (!in_frac) {
                int_digits++;
            }
        }
    }
    if (!seen_nonzero) {
        return 0;
    }
    if (i < n) {
        i++; /* the 'e' */
        if (i < n && (s[i] == '+' || s[i] == '-')) {
            exp_neg = s[i] == '-';
            i++;
        }
        for (; i < n; i++) {
            if (exp10 < 100000000L) {
                exp10 = exp10 * 10 + (s[i] - '0');
            }
        }
        if (exp_neg) {
            exp10 = -exp10;
        }
    }
    /* The value is d.ddd * 10^mag with d the first significant digit. */
    mag = int_digits > 0 ? (long)(int_digits > 100000000UL ? 100000000UL : int_digits) - 1 + exp10
                         : exp10 - (long)(zeros_after_point > 100000000UL ? 100000000UL : zeros_after_point) - 1;
    if (mag < 308) {
        return 0;
    }
    if (mag > 308) {
        return 1;
    }
    {
        locale_t c = newlocale(LC_NUMERIC_MASK, "C", (locale_t)0);
        const char *dp = ".";
        size_t dplen = 1, k, o = 0;
        char *copy;
        double v;
        int overflow;

        if (c == (locale_t)0) {
            const struct lconv *lc = localeconv();
            if (lc != NULL && lc->decimal_point != NULL && lc->decimal_point[0] != '\0') {
                dp = lc->decimal_point;
                dplen = strlen(dp);
            }
        }
        copy = malloc(n * dplen + 1);
        if (copy == NULL) {
            if (c != (locale_t)0) {
                freelocale(c);
            }
            return 1; /* cannot tell: refuse */
        }
        for (k = 0; k < n; k++) {
            if (s[k] == '.') {
                memcpy(copy + o, dp, dplen);
                o += dplen;
            } else {
                copy[o++] = s[k];
            }
        }
        copy[o] = '\0';
        errno = 0;
        if (c != (locale_t)0) {
            locale_t prev = uselocale(c);
            v = strtod(copy, NULL);
            uselocale(prev);
            freelocale(c);
        } else {
            v = strtod(copy, NULL);
        }
        overflow = errno == ERANGE && (v == HUGE_VAL || v == -HUGE_VAL);
        free(copy);
        return overflow;
    }
}

static int parse_literal(Doc *d, const char *word, int kind, int flag, size_t *out)
{
    size_t n = strlen(word);
    int rc;

    if (d->n - d->pos < n || memcmp(d->s + d->pos, word, n) != 0) {
        return P_SYNTAX;
    }
    rc = doc_new(d, kind, out);
    if (rc != P_OK) {
        return rc;
    }
    d->v[*out].flag = (unsigned char)flag;
    d->pos += n;
    return P_OK;
}

static int parse_array(Doc *d, int depth, size_t *out)
{
    size_t me;
    int rc;

    if (depth + 1 > MAX_NESTING) {
        return P_DEEP;
    }
    if (depth + 1 > d->maxdepth) {
        d->maxdepth = depth + 1;
    }
    rc = doc_new(d, J_ARR, &me);
    if (rc != P_OK) {
        return rc;
    }
    *out = me;
    d->pos++;
    skip_ws(d);
    if (d->pos < d->n && d->s[d->pos] == ']') {
        d->pos++;
        return P_OK;
    }
    for (;;) {
        size_t child;
        rc = parse_value(d, depth + 1, &child);
        if (rc != P_OK) {
            return rc;
        }
        doc_link(d, me, child);
        skip_ws(d);
        if (d->pos >= d->n) {
            return P_SYNTAX;
        }
        if (d->s[d->pos] == ',') {
            d->pos++;
            continue;
        }
        if (d->s[d->pos] == ']') {
            d->pos++;
            return P_OK;
        }
        return P_SYNTAX;
    }
}

static int parse_object(Doc *d, int depth, size_t *out)
{
    size_t me;
    int rc;

    if (depth + 1 > MAX_NESTING) {
        return P_DEEP;
    }
    if (depth + 1 > d->maxdepth) {
        d->maxdepth = depth + 1;
    }
    rc = doc_new(d, J_OBJ, &me);
    if (rc != P_OK) {
        return rc;
    }
    *out = me;
    d->pos++;
    skip_ws(d);
    if (d->pos < d->n && d->s[d->pos] == '}') {
        d->pos++;
        return P_OK;
    }
    for (;;) {
        size_t koff, klen, child;

        skip_ws(d);
        if (d->pos >= d->n || d->s[d->pos] != '"') {
            return P_SYNTAX;
        }
        rc = parse_string(d, &koff, &klen);
        if (rc != P_OK) {
            return rc;
        }
        skip_ws(d);
        if (d->pos >= d->n || d->s[d->pos] != ':') {
            return P_SYNTAX;
        }
        d->pos++;
        rc = parse_value(d, depth + 1, &child);
        if (rc != P_OK) {
            return rc;
        }
        d->v[child].key_off = koff;
        d->v[child].key_len = klen;
        doc_link(d, me, child);
        skip_ws(d);
        if (d->pos >= d->n) {
            return P_SYNTAX;
        }
        if (d->s[d->pos] == ',') {
            d->pos++;
            continue;
        }
        if (d->s[d->pos] == '}') {
            d->pos++;
            return P_OK;
        }
        return P_SYNTAX;
    }
}

static int parse_value(Doc *d, int depth, size_t *out)
{
    char c;

    skip_ws(d);
    if (d->pos >= d->n) {
        return P_SYNTAX;
    }
    c = d->s[d->pos];
    switch (c) {
    case '{':
        return parse_object(d, depth, out);
    case '[':
        return parse_array(d, depth, out);
    case '"': {
        size_t off, len;
        int rc = doc_new(d, J_STR, out);
        if (rc != P_OK) {
            return rc;
        }
        rc = parse_string(d, &off, &len);
        if (rc != P_OK) {
            return rc;
        }
        d->v[*out].a = off;
        d->v[*out].b = len;
        return P_OK;
    }
    case 't':
        return parse_literal(d, "true", J_BOOL, 1, out);
    case 'f':
        return parse_literal(d, "false", J_BOOL, 0, out);
    case 'n':
        return parse_literal(d, "null", J_NULL, 0, out);
    default:
        if (c == '-' || is_digit(c)) {
            return parse_number(d, out);
        }
        return P_SYNTAX;
    }
}

/* Parses exactly one JSON value (white space around it is allowed) from s[0..n). */
static int doc_parse(Doc *d, const char *s, size_t n, size_t *root)
{
    int rc;

    memset(d, 0, sizeof *d);
    d->s = s;
    d->n = n;
    buf_putc(&d->pool, '\0'); /* the pool pointer is never NULL */
    rc = parse_value(d, 0, root);
    if (rc == P_OK) {
        skip_ws(d);
        if (d->pos != d->n) {
            rc = P_SYNTAX;
        }
    }
    if (d->pool.failed) {
        rc = P_NOMEM;
    }
    return rc;
}

/* The last member of the object `obj` with this name (like a map filled in order), or NONE. */
static size_t obj_find(const Doc *d, size_t obj, const char *key)
{
    size_t klen = strlen(key);
    size_t found = NONE;
    size_t i;

    for (i = d->v[obj].first; i != NONE; i = d->v[i].next) {
        if (mem_eq(d->pool.p + d->v[i].key_off, d->v[i].key_len, key, klen)) {
            found = i;
        }
    }
    return found;
}

/* An integer written without fraction or exponent. Values beyond 10^17 saturate (they are out of
 * range for every parameter anyway). Never uses strtol/strtod, so the locale cannot matter. */
static int val_int(const Doc *d, size_t i, int64_t *out)
{
    const char *t;
    size_t n, k = 0;
    int neg = 0;
    int64_t v = 0;

    if (d->v[i].kind != J_NUM || !d->v[i].flag) {
        return 0;
    }
    t = d->s + d->v[i].a;
    n = d->v[i].b;
    if (k < n && t[k] == '-') {
        neg = 1;
        k++;
    }
    for (; k < n; k++) {
        if (v < INT64_C(100000000000000000)) {
            v = v * 10 + (t[k] - '0');
        }
    }
    *out = neg ? -v : v;
    return 1;
}

/* ==== the JSON writer ============================================================================ */

struct scryport_json {
    Buf *out;
    int failed;
    int depth;       /* open containers */
    int base;        /* containers that were open before the callback and may not be closed */
    int top_values;  /* complete or started values at depth 0 */
    int root_object; /* the first top-level value is an object */
    int pending_key; /* a key was written and its value is due */
    unsigned char is_obj[MAX_NESTING];
    unsigned char has_item[MAX_NESTING];
};

/* `preopened`: the writer starts inside an object that was opened for the callback (the `extra` of
 * the metrics) and that the callback may not close. */
static void wr_init(scryport_json *w, Buf *out, int preopened)
{
    memset(w, 0, sizeof *w);
    w->out = out;
    if (preopened) {
        buf_putc(out, '{');
        w->depth = w->base = 1;
        w->is_obj[0] = 1;
        w->top_values = 1;
        w->root_object = 1;
    }
}

static int wr_fail(scryport_json *w)
{
    w->failed = 1;
    return 0;
}

/* Place for a value: checks the grammar and writes the separator. */
static int wr_begin_value(scryport_json *w)
{
    int d;

    if (w->failed || w->out->failed) {
        return wr_fail(w);
    }
    if (w->depth == 0) {
        if (w->top_values >= 1) {
            return wr_fail(w);
        }
        w->top_values++;
        return 1;
    }
    d = w->depth - 1;
    if (w->is_obj[d]) {
        if (!w->pending_key) {
            return wr_fail(w);
        }
        w->pending_key = 0;
    } else {
        if (w->has_item[d]) {
            buf_putc(w->out, ',');
        }
        w->has_item[d] = 1;
    }
    return 1;
}

static void wr_container_begin(scryport_json *w, int is_object)
{
    if (w == NULL || w->failed) {
        return;
    }
    if (w->depth >= MAX_NESTING) {
        wr_fail(w);
        return;
    }
    if (!wr_begin_value(w)) {
        return;
    }
    if (w->depth == 0) {
        w->root_object = is_object;
    }
    w->is_obj[w->depth] = (unsigned char)is_object;
    w->has_item[w->depth] = 0;
    w->depth++;
    buf_putc(w->out, is_object ? '{' : '[');
}

static void wr_container_end(scryport_json *w, int is_object)
{
    if (w == NULL || w->failed) {
        return;
    }
    if (w->depth <= w->base || w->is_obj[w->depth - 1] != is_object || w->pending_key) {
        wr_fail(w);
        return;
    }
    w->depth--;
    buf_putc(w->out, is_object ? '}' : ']');
}

void scryport_json_object_begin(scryport_json *w)
{
    wr_container_begin(w, 1);
}

void scryport_json_object_end(scryport_json *w)
{
    wr_container_end(w, 1);
}

void scryport_json_array_begin(scryport_json *w)
{
    wr_container_begin(w, 0);
}

void scryport_json_array_end(scryport_json *w)
{
    wr_container_end(w, 0);
}

void scryport_json_key(scryport_json *w, const char *key)
{
    int d;

    if (w == NULL || w->failed) {
        return;
    }
    if (key == NULL || w->out->failed || w->depth == 0 || !w->is_obj[w->depth - 1] || w->pending_key) {
        wr_fail(w);
        return;
    }
    d = w->depth - 1;
    if (w->has_item[d]) {
        buf_putc(w->out, ',');
    }
    w->has_item[d] = 1;
    put_json_string(w->out, key, strlen(key));
    buf_putc(w->out, ':');
    w->pending_key = 1;
}

void scryport_json_string(scryport_json *w, const char *value)
{
    if (w == NULL || !wr_begin_value(w)) {
        return;
    }
    if (value == NULL) {
        buf_puts(w->out, "null");
    } else {
        put_json_string(w->out, value, strlen(value));
    }
}

void scryport_json_int(scryport_json *w, int64_t value)
{
    if (w == NULL || !wr_begin_value(w)) {
        return;
    }
    buf_i64(w->out, value);
}

void scryport_json_uint(scryport_json *w, uint64_t value)
{
    if (w == NULL || !wr_begin_value(w)) {
        return;
    }
    buf_u64(w->out, value);
}

void scryport_json_double(scryport_json *w, double value)
{
    if (w == NULL || w->failed) {
        return;
    }
    if (!isfinite(value)) {
        wr_fail(w);
        return;
    }
    if (!wr_begin_value(w)) {
        return;
    }
    put_double_g17(w->out, value);
}

void scryport_json_bool(scryport_json *w, int value)
{
    if (w == NULL || !wr_begin_value(w)) {
        return;
    }
    buf_puts(w->out, value ? "true" : "false");
}

void scryport_json_null(scryport_json *w)
{
    if (w == NULL || !wr_begin_value(w)) {
        return;
    }
    buf_puts(w->out, "null");
}

void scryport_json_raw(scryport_json *w, const char *json, size_t length)
{
    Doc d;
    size_t root, i;
    int rc, in_string = 0;

    if (w == NULL || w->failed) {
        return;
    }
    if (json == NULL) {
        wr_fail(w);
        return;
    }
    rc = doc_parse(&d, json, length, &root);
    if (rc == P_OK && w->depth + d.maxdepth <= MAX_NESTING) {
        /* A number the supervisor's parser would reject as out of range breaks the connection for
         * good; refuse it here like a non-finite double. */
        for (i = 0; i < d.nv; i++) {
            if (d.v[i].kind == J_NUM && number_overflows(json + d.v[i].a, d.v[i].b)) {
                rc = P_SYNTAX;
                break;
            }
        }
    }
    if (rc != P_OK || w->depth + d.maxdepth > MAX_NESTING) {
        doc_free(&d);
        wr_fail(w);
        return;
    }
    doc_free(&d);
    if (!wr_begin_value(w)) {
        return;
    }
    if (w->depth == 0) {
        /* A raw object as the top-level value counts as an object. */
        i = 0;
        while (i < length && (json[i] == ' ' || json[i] == '\t' || json[i] == '\n' || json[i] == '\r')) {
            i++;
        }
        w->root_object = i < length && json[i] == '{';
    }
    /* Drop the white space outside strings: a raw line feed would break the framing. */
    for (i = 0; i < length; i++) {
        char c = json[i];
        if (in_string) {
            buf_putc(w->out, c);
            if (c == '\\' && i + 1 < length) {
                buf_putc(w->out, json[++i]);
            } else if (c == '"') {
                in_string = 0;
            }
        } else if (c == '"') {
            in_string = 1;
            buf_putc(w->out, c);
        } else if (c != ' ' && c != '\t' && c != '\n' && c != '\r') {
            buf_putc(w->out, c);
        }
    }
}

/* The writer is usable as a result: no misuse, everything closed, and (want_object) exactly one
 * top-level value that is an object. */
static int wr_finish(const scryport_json *w, int want_object)
{
    if (w->failed || w->out->failed || w->depth != w->base || w->pending_key) {
        return 0;
    }
    if (want_object && (w->top_values != 1 || !w->root_object)) {
        return 0;
    }
    return 1;
}

/* ==== the scene builder ========================================================================== */

typedef struct Open {
    size_t id_off, id_len; /* in the pool when `owned`, else in the builder's last_id */
    int owned;
    int64_t dist;          /* distance from the origin (the root node is 0); -1: outside the region */
    int64_t out_idx;       /* index into the output, -1 when the node is not returned */
    int64_t hint;          /* the application's child count, -1 unknown */
    int counting;          /* direct children are counted into the node's child_count */
} Open;

typedef struct OutNode {
    size_t id_off, id_len;
    size_t kind_off, kind_len;
    size_t parent_off, parent_len;
    int has_parent;
    size_t label_off, label_len;
    int has_label;
    int visible;
    scryport_rect bounds;
    int has_bounds;
    size_t child_count;
    size_t props_off, props_len;
} OutNode;

enum { SCENE_TREE, SCENE_NODE };

struct scryport_scene {
    int mode;
    const char *root;
    size_t root_len;
    int has_root;
    const char *find;
    size_t find_len;
    int64_t depth; /* 0: no limit */
    int64_t limit; /* 0: no limit */
    const char *type_f;
    size_t type_len;
    int has_type;
    const char *label_f;
    size_t label_len;
    int has_label;
    OutNode *out;
    size_t nout, cap_out;
    Open *stack;
    size_t nstack, cap_stack;
    Open last;
    int have_last;
    Buf pool;    /* every string of the output */
    Buf last_id; /* the id of the last node when it is not in the pool */
    int found;   /* the root (or the node asked for) was seen */
    int truncated;
    int done;
    int failed;  /* props that are not one JSON object */
    int oom;
    int64_t props_idx; /* the output node whose props may be written, -1 none */
    int props_taken;
    Buf pbuf;
    scryport_json pw;
};

static void scene_free(scryport_scene *s)
{
    free(s->out);
    free(s->stack);
    buf_free(&s->pool);
    buf_free(&s->last_id);
    buf_free(&s->pbuf);
    memset(s, 0, sizeof *s);
}

static void scene_init(scryport_scene *s, int mode)
{
    memset(s, 0, sizeof *s);
    s->mode = mode;
    s->props_idx = -1;
    buf_putc(&s->pool, '\0'); /* the pool pointer is never NULL */
}

static size_t pool_add(scryport_scene *s, const char *p, size_t n)
{
    size_t off = s->pool.len;
    buf_put(&s->pool, p, n);
    return off;
}

/* The props writer of the node emitted last is done: keep what it wrote. */
static void scene_close_props(scryport_scene *s)
{
    if (s->props_taken) {
        s->props_taken = 0;
        if (s->pbuf.failed || s->pool.failed) {
            s->oom = 1;
            s->done = 1;
        } else if (s->pw.top_values == 0 && s->pw.depth == 0 && !s->pw.failed) {
            /* it took the writer and wrote nothing: the node has no props */
        } else if (!wr_finish(&s->pw, 1)) {
            s->failed = 1;
            s->done = 1;
        } else {
            OutNode *n = &s->out[s->props_idx];
            n->props_off = pool_add(s, s->pbuf.p, s->pbuf.len);
            n->props_len = s->pbuf.len;
        }
    }
    s->props_idx = -1;
}

int scryport_node(scryport_scene *s, const char *id, const char *type, const char *label,
                  int visible, const scryport_rect *bounds, int children)
{
    Open *top;
    Open open;
    int64_t dist = -1;
    int considered, matched;
    size_t id_len, type_len, label_len = 0;

    if (s == NULL) {
        return 0;
    }
    scene_close_props(s);
    if (s->done) {
        return 0;
    }
    if (id == NULL) {
        id = "";
    }
    if (type == NULL) {
        type = "";
    }
    id_len = strlen(id);
    type_len = strlen(type);
    if (label != NULL) {
        label_len = strlen(label);
    }
    top = s->nstack > 0 ? &s->stack[s->nstack - 1] : NULL;

    /* Where is this node, relative to the origin of the walk? */
    if (s->mode == SCENE_NODE) {
        if (mem_eq(id, id_len, s->find, s->find_len)) {
            s->found = 1;
            dist = 0;
        }
    } else if (!s->has_root) {
        /* The origin is a virtual top node: top-level nodes are at distance 1. */
        if (top == NULL) {
            dist = 1;
        } else if (top->dist >= 0) {
            dist = top->dist + 1;
        }
    } else if (!s->found) {
        if (mem_eq(id, id_len, s->root, s->root_len)) {
            s->found = 1;
            dist = 0;
        }
    } else if (top != NULL && top->dist >= 0) {
        dist = top->dist + 1;
    } else {
        /* The walk left the subtree of the root: nothing more can match. */
        s->done = 1;
        return 0;
    }

    /* A direct child of a node at the depth limit is only counted. */
    if (top != NULL && top->counting && top->out_idx >= 0) {
        s->out[top->out_idx].child_count += 1;
    }

    considered = dist >= 0 && (s->depth == 0 || dist <= s->depth);
    matched = considered;
    if (matched && s->mode == SCENE_TREE) {
        if (s->has_type && !mem_eq(type, type_len, s->type_f, s->type_len)) {
            matched = 0;
        }
        if (matched && s->has_label) {
            matched = label != NULL && mem_contains(label, label_len, s->label_f, s->label_len);
        }
    }

    memset(&open, 0, sizeof open);
    open.dist = dist;
    open.out_idx = -1;
    open.hint = children;
    open.id_len = id_len;
    if (considered) {
        open.id_off = pool_add(s, id, id_len);
        open.owned = 1;
    } else {
        s->last_id.len = 0;
        buf_put(&s->last_id, id, id_len);
    }
    if (matched) {
        OutNode *out;

        if (s->limit > 0 && (int64_t)s->nout >= s->limit) {
            /* A further node matched but is not returned. */
            s->truncated = 1;
            s->done = 1;
            return 0;
        }
        if (s->nout == s->cap_out) {
            size_t nc = s->cap_out != 0 ? s->cap_out * 2 : 16;
            OutNode *np = realloc(s->out, nc * sizeof *np);
            if (np == NULL) {
                s->oom = 1;
                s->done = 1;
                return 0;
            }
            s->out = np;
            s->cap_out = nc;
        }
        out = &s->out[s->nout];
        memset(out, 0, sizeof *out);
        out->id_off = open.id_off;
        out->id_len = open.id_len;
        out->kind_off = pool_add(s, type, type_len);
        out->kind_len = type_len;
        out->visible = visible != 0;
        if (top != NULL) {
            out->parent_off = top->id_off;
            out->parent_len = top->id_len;
            out->has_parent = 1;
        }
        if (label != NULL) {
            out->label_off = pool_add(s, label, label_len);
            out->label_len = label_len;
            out->has_label = 1;
        }
        if (bounds != NULL) {
            out->bounds = *bounds;
            out->has_bounds = 1;
        }
        {
            int at_limit = s->mode == SCENE_TREE && s->depth > 0 && dist == s->depth;
            if (at_limit && children > 0) {
                out->child_count = (size_t)children;
            }
            open.counting = at_limit && children < 0;
        }
        open.out_idx = (int64_t)s->nout;
        s->props_idx = (int64_t)s->nout;
        s->nout++;
    }
    s->last = open;
    s->have_last = 1;
    if (s->mode == SCENE_NODE && s->found) {
        s->done = 1;
    }
    if (s->pool.failed || s->last_id.failed) {
        s->oom = 1;
        s->done = 1;
        s->props_idx = -1;
    }
    return !s->done;
}

scryport_json *scryport_node_props(scryport_scene *s)
{
    if (s == NULL || s->props_idx < 0 || s->oom) {
        return NULL;
    }
    if (!s->props_taken) {
        s->props_taken = 1;
        s->pbuf.len = 0;
        wr_init(&s->pw, &s->pbuf, 0);
    }
    return &s->pw;
}

void scryport_begin_children(scryport_scene *s)
{
    Open o;

    if (s == NULL) {
        return;
    }
    scene_close_props(s);
    if (s->nstack == s->cap_stack) {
        size_t nc = s->cap_stack != 0 ? s->cap_stack * 2 : 16;
        Open *np = realloc(s->stack, nc * sizeof *np);
        if (np == NULL) {
            s->oom = 1;
            s->done = 1;
            return;
        }
        s->stack = np;
        s->cap_stack = nc;
    }
    if (s->have_last) {
        o = s->last;
        if (!o.owned) {
            /* The parent's id is needed by its children, which come after the application's
             * string may have gone away. */
            o.id_off = pool_add(s, s->last_id.p, s->last_id.len);
            o.id_len = s->last_id.len;
            o.owned = 1;
            if (s->pool.failed) {
                s->oom = 1;
                s->done = 1;
            }
        }
    } else {
        /* Misuse (no node to attach to): everything below is outside the region. */
        memset(&o, 0, sizeof o);
        o.dist = -1;
        o.out_idx = -1;
        o.hint = -1;
        o.owned = 1;
    }
    s->stack[s->nstack++] = o;
    s->have_last = 0;
}

void scryport_end_children(scryport_scene *s)
{
    if (s == NULL) {
        return;
    }
    scene_close_props(s);
    if (s->nstack > 0) {
        s->nstack--;
    }
    s->have_last = 0;
}

int scryport_skip_children(scryport_scene *s)
{
    if (s == NULL) {
        return 1;
    }
    if (s->done) {
        return 1;
    }
    if (!s->have_last) {
        return 0;
    }
    if (s->last.dist < 0) {
        return 0; /* the root may be further down */
    }
    if (s->depth > 0 && s->last.dist >= s->depth) {
        if (s->last.dist > s->depth) {
            return 1;
        }
        /* At the limit: only the count of the children is needed, and only for returned nodes. */
        return s->last.out_idx < 0 || s->last.hint >= 0;
    }
    return 0;
}

static void put_pool_string(Buf *b, const scryport_scene *s, size_t off, size_t len)
{
    put_json_string(b, s->pool.p + off, len);
}

static void scene_write_node(Buf *b, const scryport_scene *s, const OutNode *n)
{
    buf_puts(b, "{\"id\":");
    put_pool_string(b, s, n->id_off, n->id_len);
    buf_puts(b, ",\"type\":");
    put_pool_string(b, s, n->kind_off, n->kind_len);
    buf_puts(b, ",\"parent\":");
    if (n->has_parent) {
        put_pool_string(b, s, n->parent_off, n->parent_len);
    } else {
        buf_puts(b, "null");
    }
    if (n->has_label) {
        buf_puts(b, ",\"label\":");
        put_pool_string(b, s, n->label_off, n->label_len);
    }
    buf_puts(b, ",\"visible\":");
    buf_puts(b, n->visible ? "true" : "false");
    if (n->has_bounds) {
        buf_puts(b, ",\"bounds\":{\"x\":");
        buf_i64(b, n->bounds.x);
        buf_puts(b, ",\"y\":");
        buf_i64(b, n->bounds.y);
        buf_puts(b, ",\"width\":");
        buf_i64(b, n->bounds.width);
        buf_puts(b, ",\"height\":");
        buf_i64(b, n->bounds.height);
        buf_putc(b, '}');
    }
    if (n->child_count > 0) {
        buf_puts(b, ",\"child_count\":");
        buf_u64(b, (uint64_t)n->child_count);
    }
    if (n->props_len > 0) {
        buf_puts(b, ",\"props\":");
        buf_put(b, s->pool.p + n->props_off, n->props_len);
    }
    buf_putc(b, '}');
}

/* ==== the adapter ================================================================================ */

typedef struct Pending {
    uint64_t due; /* answered in the poll whose frame is `due` */
    char *id;     /* the request id as JSON text */
    size_t id_len;
} Pending;

/* One queued log entry. The message is already cut; invalid UTF-8 is replaced when it is written. */
typedef struct LogEntry {
    int level;        /* SCRYPORT_LOG_* */
    uint64_t frame;   /* the poll count when scryport_log() was called */
    uint64_t dropped; /* entries dropped before this one was queued, 0: none */
    char *msg;
    size_t len;
} LogEntry;

typedef struct Adapter {
    int active; /* 0: inert (never connected, disconnected, shut down) */
    int fd;
    uint64_t frame; /* the number of polls */
    char *app_name;
    char *app_version;
    scryport_state_fn state;
    scryport_scene_fn scene;
    scryport_metrics_fn metrics;
    scryport_capture_fn capture;
    scryport_dispatch_fn dispatch;
    int log_on; /* config.log: Log.subscribe is offered and scryport_log() queues */
    void *user;
    LogEntry *logq; /* a ring of MAX_LOG_QUEUE entries, allocated by the first scryport_log() */
    size_t log_head, log_count;
    uint64_t log_dropped; /* entries dropped since the last one that was queued */
    int log_subscribed;
    Buf rbuf; /* received bytes; [rstart..] is unconsumed */
    size_t rstart;
    Buf wbuf; /* bytes not yet sent; [wpos..] is unsent */
    size_t wpos;
    Pending *pending;
    size_t npending, cap_pending;
    double intervals[METRIC_WINDOW]; /* ms between consecutive polls (a ring) */
    int n_intervals;
    int next_slot;
    struct timespec last_tick;
    int have_tick;
} Adapter;

static Adapter g_adapter = {.fd = -1};
static int g_busy; /* inside scryport_poll: calls from callbacks are ignored */

static char *copy_string(const char *s)
{
    size_t n = s != NULL ? strlen(s) : 0;
    char *p = malloc(n + 1);
    if (p != NULL) {
        if (n > 0) {
            memcpy(p, s, n);
        }
        p[n] = '\0';
    }
    return p;
}

/* The adapter becomes inert: the socket is closed. The buffers are kept until the end of the
 * current poll (a line being handled points into them) and freed by adapter_release. */
static void connection_lost(Adapter *a)
{
    if (a->fd != -1) {
        close(a->fd);
        a->fd = -1;
    }
    a->active = 0;
}

static void adapter_release(Adapter *a)
{
    size_t i;

    for (i = 0; i < a->npending; i++) {
        free(a->pending[i].id);
    }
    free(a->pending);
    a->pending = NULL;
    a->npending = a->cap_pending = 0;
    if (a->logq != NULL) {
        for (i = 0; i < a->log_count; i++) {
            free(a->logq[(a->log_head + i) % MAX_LOG_QUEUE].msg);
        }
        free(a->logq);
        a->logq = NULL;
    }
    a->log_head = a->log_count = 0;
    a->log_dropped = 0;
    a->log_subscribed = 0;
    buf_free(&a->rbuf);
    buf_free(&a->wbuf);
    a->rstart = a->wpos = 0;
    free(a->app_name);
    free(a->app_version);
    a->app_name = a->app_version = NULL;
}

/* One non-blocking, close-on-exec attempt to connect to $SCRYPORT_DEBUG_SOCKET. A non-blocking
 * AF_UNIX connect either completes at once or fails (ENOENT, EAGAIN, ...), so it never blocks. */
static int connect_from_env(void)
{
    const char *env = getenv(ENV_SOCKET);
    struct sockaddr_un addr;
    size_t n;
    int fd;

    if (env == NULL || env[0] == '\0') {
        return -1;
    }
    n = strlen(env);
    memset(&addr, 0, sizeof addr);
    if (n >= sizeof addr.sun_path) {
        return -1;
    }
    addr.sun_family = AF_UNIX;
    memcpy(addr.sun_path, env, n);

#if defined(SOCK_CLOEXEC) && defined(SOCK_NONBLOCK)
    fd = socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC | SOCK_NONBLOCK, 0);
    if (fd == -1) {
        return -1;
    }
#else
    fd = socket(AF_UNIX, SOCK_STREAM, 0);
    if (fd == -1) {
        return -1;
    }
    {
        int flags = fcntl(fd, F_GETFL);
        if (fcntl(fd, F_SETFD, FD_CLOEXEC) == -1 || flags == -1 ||
            fcntl(fd, F_SETFL, flags | O_NONBLOCK) == -1) {
            close(fd);
            return -1;
        }
    }
#endif
#ifdef SOCKET_NOSIGPIPE
    {
        int on = 1;
        if (setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &on, (socklen_t)sizeof on) != 0) {
            close(fd);
            return -1;
        }
    }
#endif
    if (connect(fd, (const struct sockaddr *)&addr, (socklen_t)sizeof addr) != 0) {
        close(fd);
        return -1;
    }
    return fd;
}

/* Reads what the socket has (at most MAX_READ_PER_POLL). End of file and errors end the connection. */
static void read_socket(Adapter *a)
{
    size_t total = 0;

    while (total < MAX_READ_PER_POLL) {
        ssize_t r;

        if (!buf_reserve(&a->rbuf, READ_CHUNK)) {
            connection_lost(a);
            return;
        }
        r = recv(a->fd, a->rbuf.p + a->rbuf.len, READ_CHUNK, 0);
        if (r > 0) {
            a->rbuf.len += (size_t)r;
            total += (size_t)r;
            continue;
        }
        if (r == 0) {
            connection_lost(a); /* end of file */
            return;
        }
        if (errno == EINTR) {
            continue;
        }
        if (errno == EAGAIN || errno == EWOULDBLOCK) {
            return; /* nothing more to read now */
        }
        connection_lost(a);
        return;
    }
}

/* Sends as much of the write buffer as the socket takes; the rest waits for the next poll. */
static void flush_socket(Adapter *a)
{
    while (a->active && a->wpos < a->wbuf.len) {
        ssize_t r = send(a->fd, a->wbuf.p + a->wpos, a->wbuf.len - a->wpos, SEND_FLAGS);
        if (r > 0) {
            a->wpos += (size_t)r;
            continue;
        }
        if (r < 0 && errno == EINTR) {
            continue;
        }
        if (r == 0 || (r < 0 && (errno == EAGAIN || errno == EWOULDBLOCK))) {
            break;
        }
        connection_lost(a);
        return;
    }
    if (!a->active) {
        return;
    }
    if (a->wpos == a->wbuf.len) {
        a->wbuf.len = 0;
        a->wpos = 0;
    } else if (a->wpos > 1024 * 1024 && a->wpos * 2 > a->wbuf.len) {
        memmove(a->wbuf.p, a->wbuf.p + a->wpos, a->wbuf.len - a->wpos);
        a->wbuf.len -= a->wpos;
        a->wpos = 0;
    }
}

/* Appends `{"jsonrpc":"2.0","id":<id>,"<key>":<body>}` and a line feed to the bytes waiting to be
 * sent. A line (line feed included) over MAX_LINE is never sent: the supervisor ends the connection
 * on such a line. Returns 0 when it was too long (nothing was queued). */
static int queue_message(Adapter *a, const char *id, size_t id_len, const char *key, const char *body,
                         size_t body_len)
{
    static const char head[] = "{\"jsonrpc\":\"2.0\",\"id\":";
    size_t key_len = strlen(key);
    size_t total = (sizeof head - 1) + id_len + 2 + key_len + 2 + body_len + 2;

    if (!a->active) {
        return 1;
    }
    if (total > MAX_LINE) {
        return 0;
    }
    buf_put(&a->wbuf, head, sizeof head - 1);
    buf_put(&a->wbuf, id, id_len);
    buf_put(&a->wbuf, ",\"", 2);
    buf_put(&a->wbuf, key, key_len);
    buf_put(&a->wbuf, "\":", 2);
    buf_put(&a->wbuf, body, body_len);
    buf_put(&a->wbuf, "}\n", 2);
    if (a->wbuf.failed || a->wbuf.len - a->wpos > MAX_WRITE_BACKLOG) {
        connection_lost(a);
    }
    return 1;
}

/* `index` >= 0 adds the error data {"index": index} (Input.dispatchEvent). */
static void send_error_data(Adapter *a, const char *id, size_t id_len, int code, const char *msg,
                            size_t msg_len, int64_t index)
{
    Buf body = {NULL, 0, 0, 0};

    buf_puts(&body, "{\"code\":");
    buf_i64(&body, code);
    buf_puts(&body, ",\"message\":");
    put_json_string(&body, msg, msg_len);
    if (index >= 0) {
        buf_puts(&body, ",\"data\":{\"index\":");
        buf_i64(&body, index);
        buf_putc(&body, '}');
    }
    buf_putc(&body, '}');
    if (body.failed) {
        connection_lost(a);
    } else {
        (void)queue_message(a, id, id_len, "error", body.p, body.len);
    }
    buf_free(&body);
}

static void send_error(Adapter *a, const char *id, size_t id_len, int code, const char *msg,
                       size_t msg_len)
{
    send_error_data(a, id, id_len, code, msg, msg_len, -1);
}

static void send_result(Adapter *a, const char *id, size_t id_len, const char *result, size_t len)
{
    if (!queue_message(a, id, id_len, "result", result, len)) {
        /* The supervisor ends the connection on a longer line, and the adapter never reconnects:
         * answer with an error instead. */
        send_error(a, id, id_len, ERR_APP_FAILED, RESULT_TOO_LARGE, strlen(RESULT_TOO_LARGE));
    }
}

/* ---- requests ---- */

static const char *const METHODS[] = {"Application.getInfo",    "Runtime.getState",
                                      "Scene.getTree",          "Scene.getNode",
                                      "Renderer.getMetrics",    "Renderer.waitFrames",
                                      "Renderer.captureFrame",  "Input.dispatchEvent",
                                      "Log.subscribe"};
#define N_METHODS (sizeof METHODS / sizeof METHODS[0])

static int method_is(const char *m, size_t n, const char *name)
{
    return mem_eq(m, n, name, strlen(name));
}

static int implemented(const Adapter *a, const char *m, size_t n)
{
    if (method_is(m, n, "Application.getInfo") || method_is(m, n, "Renderer.getMetrics") ||
        method_is(m, n, "Renderer.waitFrames")) {
        return 1;
    }
    if (method_is(m, n, "Runtime.getState")) {
        return a->state != NULL;
    }
    if (method_is(m, n, "Scene.getTree") || method_is(m, n, "Scene.getNode")) {
        return a->scene != NULL;
    }
    if (method_is(m, n, "Renderer.captureFrame")) {
        return a->capture != NULL;
    }
    if (method_is(m, n, "Input.dispatchEvent")) {
        return a->dispatch != NULL;
    }
    if (method_is(m, n, "Log.subscribe")) {
        return a->log_on;
    }
    return 0;
}

/* The error of one request: a code and a message (bytes, written as a JSON string). */
typedef struct Rpc {
    Adapter *a;
    int code;
    Buf msg;
    int64_t index; /* the error data {"index": index} when >= 0 */
} Rpc;

static int rpc_fail(Rpc *r, int code, const char *text)
{
    r->code = code;
    r->msg.len = 0;
    buf_puts(&r->msg, text);
    return code;
}

/* "<before><bytes><after>"; at most MAX_ECHO bytes of the request text, then "\u2026" if it was cut. */
static int rpc_fail_with(Rpc *r, int code, const char *before, const char *bytes, size_t n,
                         const char *after)
{
    r->code = code;
    int cut = n > MAX_ECHO;

    r->msg.len = 0;
    buf_puts(&r->msg, before);
    if (cut) {
        /* Back up to the start of a UTF-8 sequence, so the echo stays valid UTF-8. */
        n = MAX_ECHO;
        while (n > 0 && ((unsigned char)bytes[n] & 0xC0) == 0x80) {
            n--;
        }
    }
    buf_put(&r->msg, bytes, n);
    if (cut) {
        buf_puts(&r->msg, "\xE2\x80\xA6"); /* U+2026 */
    }
    buf_puts(&r->msg, after);
    return code;
}

static int rpc_oom(Rpc *r)
{
    return rpc_fail(r, ERR_INTERNAL, "out of memory");
}

/* A string parameter: 0 absent, 1 present, -1 present but not a string. */
static int param_string(const Doc *d, size_t params, const char *key, const char **p, size_t *n)
{
    size_t i;

    if (params == NONE) {
        return 0;
    }
    i = obj_find(d, params, key);
    if (i == NONE) {
        return 0;
    }
    if (d->v[i].kind != J_STR) {
        return -1;
    }
    *p = d->pool.p + d->v[i].a;
    *n = d->v[i].b;
    return 1;
}

/* A positive integer parameter (1 to 2^31): 0 absent, 1 present, -1 present but invalid. */
static int param_positive(const Doc *d, size_t params, const char *key, int64_t *out)
{
    size_t i;
    int64_t v;

    if (params == NONE) {
        return 0;
    }
    i = obj_find(d, params, key);
    if (i == NONE) {
        return 0;
    }
    if (!val_int(d, i, &v) || v < 1 || v > ((int64_t)1 << 31)) {
        return -1;
    }
    *out = v;
    return 1;
}

static int m_info(Rpc *r, Buf *out)
{
    Adapter *a = r->a;
    size_t i;
    int first = 1;

    buf_puts(out, "{\"protocol\":");
    buf_i64(out, PROTOCOL_VERSION);
    buf_puts(out, ",\"adapter\":{\"name\":\"" SCRYPORT_C_ADAPTER_NAME "\",\"version\":\"" SCRYPORT_C_ADAPTER_VERSION
                  "\"},\"app\":{\"name\":");
    put_json_string(out, a->app_name, strlen(a->app_name));
    buf_puts(out, ",\"version\":");
    put_json_string(out, a->app_version, strlen(a->app_version));
    buf_puts(out, "},\"methods\":[");
    for (i = 0; i < N_METHODS; i++) {
        if (!implemented(a, METHODS[i], strlen(METHODS[i]))) {
            continue;
        }
        if (!first) {
            buf_putc(out, ',');
        }
        first = 0;
        put_json_string(out, METHODS[i], strlen(METHODS[i]));
    }
    buf_puts(out, "]}");
    return 0;
}

static int m_state(Rpc *r, Buf *out)
{
    Adapter *a = r->a;
    scryport_json w;
    int rc;

    buf_puts(out, "{\"frame\":");
    buf_u64(out, a->frame);
    buf_puts(out, ",\"state\":");
    wr_init(&w, out, 0);
    rc = a->state(&w, a->user);
    if (out->failed) {
        return rpc_oom(r);
    }
    if (rc != 0) {
        return rpc_fail(r, ERR_APP_FAILED, "the application failed to produce its state");
    }
    if (!wr_finish(&w, 1)) {
        return rpc_fail(r, ERR_APP_FAILED, "the application state could not be encoded");
    }
    buf_putc(out, '}');
    return 0;
}

static int m_metrics(Rpc *r, Buf *out)
{
    Adapter *a = r->a;
    double last = 0, sum = 0, peak = 0, avg = 0, fps = 0;
    int n = a->n_intervals, i;
    scryport_json w;

    if (n > 0) {
        last = a->intervals[(a->next_slot + METRIC_WINDOW - 1) % METRIC_WINDOW];
        for (i = 0; i < n; i++) {
            double v = a->intervals[i];
            sum += v;
            if (v > peak) {
                peak = v;
            }
        }
        avg = sum / n;
        fps = avg > 0 ? 1000.0 / avg : 0;
    }
    buf_puts(out, "{\"frame\":");
    buf_u64(out, a->frame);
    buf_puts(out, ",\"fps\":");
    put_fixed2(out, fps);
    buf_puts(out, ",\"frame_time_ms\":{\"last\":");
    put_fixed2(out, last);
    buf_puts(out, ",\"avg\":");
    put_fixed2(out, avg);
    buf_puts(out, ",\"max\":");
    put_fixed2(out, peak);
    buf_puts(out, "},\"extra\":");
    wr_init(&w, out, 1);
    if (a->metrics != NULL) {
        int rc = a->metrics(&w, a->user);
        if (out->failed) {
            return rpc_oom(r);
        }
        if (rc != 0) {
            return rpc_fail(r, ERR_APP_FAILED, "the application failed to produce its metrics");
        }
        if (!wr_finish(&w, 0)) {
            return rpc_fail(r, ERR_APP_FAILED, "an extra metric could not be encoded");
        }
    }
    buf_puts(out, "}}");
    return 0;
}

static int scene_error(Rpc *r, const scryport_scene *s)
{
    if (s->oom || s->pool.failed || s->last_id.failed || s->pbuf.failed) {
        return rpc_oom(r);
    }
    if (s->failed) {
        return rpc_fail(r, ERR_APP_FAILED, "the props of a scene node could not be encoded");
    }
    return 0;
}

static int m_tree(Rpc *r, const Doc *d, size_t params, Buf *out)
{
    Adapter *a = r->a;
    scryport_scene s;
    int64_t n = 0;
    int rc, status;
    size_t i;

    scene_init(&s, SCENE_TREE);
    status = param_string(d, params, "root", &s.root, &s.root_len);
    if (status < 0) {
        rc = rpc_fail(r, ERR_INVALID_PARAMS, "'root' must be a string");
        goto done;
    }
    s.has_root = status > 0;
    status = param_positive(d, params, "depth", &n);
    if (status < 0) {
        rc = rpc_fail(r, ERR_INVALID_PARAMS, "'depth' must be a positive integer");
        goto done;
    }
    if (status > 0) {
        s.depth = n;
    }
    status = param_positive(d, params, "limit", &n);
    if (status < 0) {
        rc = rpc_fail(r, ERR_INVALID_PARAMS, "'limit' must be a positive integer");
        goto done;
    }
    if (status > 0) {
        s.limit = n;
    }
    status = param_string(d, params, "type", &s.type_f, &s.type_len);
    if (status < 0) {
        rc = rpc_fail(r, ERR_INVALID_PARAMS, "'type' must be a string");
        goto done;
    }
    s.has_type = status > 0;
    status = param_string(d, params, "label", &s.label_f, &s.label_len);
    if (status < 0) {
        rc = rpc_fail(r, ERR_INVALID_PARAMS, "'label' must be a string");
        goto done;
    }
    s.has_label = status > 0;

    a->scene(&s, a->user);
    scene_close_props(&s);

    rc = scene_error(r, &s);
    if (rc != 0) {
        goto done;
    }
    if (s.has_root && !s.found) {
        rc = rpc_fail_with(r, ERR_NODE_NOT_FOUND, "no node '", s.root, s.root_len, "'");
        goto done;
    }
    buf_puts(out, "{\"frame\":");
    buf_u64(out, a->frame);
    buf_puts(out, ",\"nodes\":[");
    for (i = 0; i < s.nout; i++) {
        if (i > 0) {
            buf_putc(out, ',');
        }
        scene_write_node(out, &s, &s.out[i]);
    }
    buf_puts(out, "],\"truncated\":");
    buf_puts(out, s.truncated ? "true" : "false");
    buf_putc(out, '}');
    rc = 0;
done:
    scene_free(&s);
    return rc;
}

static int m_node(Rpc *r, const Doc *d, size_t params, Buf *out)
{
    Adapter *a = r->a;
    scryport_scene s;
    int rc;

    scene_init(&s, SCENE_NODE);
    if (param_string(d, params, "id", &s.find, &s.find_len) != 1) {
        rc = rpc_fail(r, ERR_INVALID_PARAMS, "'id' must be a string");
        goto done;
    }
    a->scene(&s, a->user);
    scene_close_props(&s);

    rc = scene_error(r, &s);
    if (rc != 0) {
        goto done;
    }
    if (!s.found || s.nout == 0) {
        rc = rpc_fail_with(r, ERR_NODE_NOT_FOUND, "no node '", s.find, s.find_len, "'");
        goto done;
    }
    buf_puts(out, "{\"frame\":");
    buf_u64(out, a->frame);
    buf_puts(out, ",\"node\":");
    scene_write_node(out, &s, &s.out[0]);
    buf_putc(out, '}');
    rc = 0;
done:
    scene_free(&s);
    return rc;
}

/* ==== Renderer.captureFrame (doc/phase5.md section 6.3) ========================================== */

#define MSG_FRAME_FAILED "the application failed to produce a frame"
#define MSG_FRAME_TOO_LARGE "the frame is too large"
#define MSG_FRAME_INVALID "the frame size is invalid"

enum { FRAME_NONE, FRAME_OK, FRAME_FAILED };

/* The state of one request, on the stack of m_capture. */
struct scryport_frame {
    const char *path;  /* NUL-terminated */
    int state;         /* FRAME_NONE until scryport_frame_rgba() was called */
    int file_created;  /* the file exists and goes away when the request fails */
    int32_t width, height;
    char error[300];   /* the message of the failure, when state is FRAME_FAILED */
};

/* Records the first failure and removes the file, if one was created. */
static void frame_fail(scryport_frame *f, const char *text)
{
    if (f->state != FRAME_FAILED) {
        (void)snprintf(f->error, sizeof f->error, "%s", text);
    }
    f->state = FRAME_FAILED;
    if (f->file_created) {
        (void)unlink(f->path);
        f->file_created = 0;
    }
}

static void frame_write_failed(scryport_frame *f, int err)
{
    char msg[300];

    (void)snprintf(msg, sizeof msg, "the frame could not be written: %s", strerror(err));
    frame_fail(f, msg);
}

static int write_all(int fd, const unsigned char *p, size_t n)
{
    while (n > 0) {
        ssize_t w = write(fd, p, n);

        if (w < 0) {
            if (errno == EINTR) {
                continue;
            }
            return -1;
        }
        if (w == 0) {
            errno = EIO;
            return -1;
        }
        p += (size_t)w;
        n -= (size_t)w;
    }
    return 0;
}

int scryport_frame_rgba(scryport_frame *f, int32_t width, int32_t height, ptrdiff_t stride,
                        const void *pixels)
{
    uint64_t row_bytes, abs_stride;
    const unsigned char *rows = pixels;
    int fd, err = 0;
    int32_t y;

    if (f == NULL) {
        return -1;
    }
    if (f->state != FRAME_NONE) {
        frame_fail(f, MSG_FRAME_FAILED); /* a second call fails the request */
        return -1;
    }
    if (pixels == NULL) {
        frame_fail(f, MSG_FRAME_FAILED);
        return -1;
    }
    if (width < 1 || height < 1) {
        frame_fail(f, MSG_FRAME_INVALID);
        return -1;
    }
    if ((uint64_t)width * (uint64_t)height > MAX_FRAME_PIXELS) {
        frame_fail(f, MSG_FRAME_TOO_LARGE);
        return -1;
    }
    row_bytes = (uint64_t)width * 4;
    abs_stride = stride < 0 ? (uint64_t)0 - (uint64_t)stride : (uint64_t)stride;
    if (abs_stride < row_bytes || (height > 1 && abs_stride > (uint64_t)PTRDIFF_MAX / (uint64_t)(height - 1))) {
        frame_fail(f, MSG_FRAME_INVALID);
        return -1;
    }
    fd = open(f->path, O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC, 0600);
    if (fd == -1) {
        frame_write_failed(f, errno);
        return -1;
    }
    f->file_created = 1;
    if (stride > 0 && (uint64_t)stride == row_bytes) {
        /* no padding between the rows: one write */
        if (write_all(fd, rows, (size_t)row_bytes * (size_t)height) != 0) {
            err = errno;
        }
    } else {
        for (y = 0; y < height && err == 0; y++) {
            if (write_all(fd, rows + (ptrdiff_t)y * stride, (size_t)row_bytes) != 0) {
                err = errno;
            }
        }
    }
    if (close(fd) != 0 && err == 0 && errno != EINTR) {
        err = errno;
    }
    if (err != 0) {
        frame_write_failed(f, err);
        return -1;
    }
    f->width = width;
    f->height = height;
    f->state = FRAME_OK;
    return 0;
}

static int m_capture(Rpc *r, const Doc *d, size_t params, Buf *out)
{
    Adapter *a = r->a;
    scryport_frame f;
    const char *p = NULL;
    size_t n = 0;
    char *path;
    int rc;

    if (param_string(d, params, "path", &p, &n) != 1) {
        return rpc_fail(r, ERR_INVALID_PARAMS, "'path' must be a string");
    }
    if (n > 0 && memchr(p, '\0', n) != NULL) {
        return rpc_fail(r, ERR_INVALID_PARAMS, "'path' must not contain a NUL byte");
    }
    path = malloc(n + 1);
    if (path == NULL) {
        return rpc_oom(r);
    }
    if (n > 0) {
        memcpy(path, p, n);
    }
    path[n] = '\0';
    memset(&f, 0, sizeof f);
    f.path = path;
    rc = a->capture(&f, a->user);
    if (f.state == FRAME_FAILED) {
        rc = rpc_fail(r, ERR_APP_FAILED, f.error); /* the file is gone already */
    } else if (rc != 0 || f.state != FRAME_OK) {
        if (f.file_created) {
            (void)unlink(path);
        }
        rc = rpc_fail(r, ERR_APP_FAILED, MSG_FRAME_FAILED);
    } else {
        buf_puts(out, "{\"frame\":");
        buf_u64(out, a->frame);
        buf_puts(out, ",\"width\":");
        buf_i64(out, f.width);
        buf_puts(out, ",\"height\":");
        buf_i64(out, f.height);
        buf_puts(out, ",\"format\":\"rgba8\"}");
        rc = 0;
    }
    free(path);
    return rc;
}

/* ==== Input.dispatchEvent (doc/phase5.md section 6.5) =========================================== */

static const char *const EVENT_NAMES[] = {"pointer_move", "pointer_down", "pointer_up", "wheel",
                                          "key_down",     "key_up",       "text"};
#define N_EVENT_TYPES (sizeof EVENT_NAMES / sizeof EVENT_NAMES[0])

/* The strings of one event, in the request's string pool (not NUL-terminated there). */
typedef struct EventSrc {
    const char *key, *text;
    size_t key_len, text_len;
} EventSrc;

static int event_fail(Rpc *r, size_t index, const char *what)
{
    char msg[160];

    (void)snprintf(msg, sizeof msg, "event %zu: %s", index, what);
    rpc_fail(r, ERR_INVALID_PARAMS, msg);
    return 0;
}

static int event_int(Rpc *r, const Doc *d, size_t ev, size_t index, const char *name, int32_t *out)
{
    size_t i = obj_find(d, ev, name);
    int64_t v;
    char what[80];

    if (i == NONE || !val_int(d, i, &v) || v < INT32_MIN || v > INT32_MAX) {
        (void)snprintf(what, sizeof what, "'%s' must be an integer from -2147483648 to 2147483647", name);
        return event_fail(r, index, what);
    }
    *out = (int32_t)v;
    return 1;
}

/* A string member that is not empty when `non_empty` and has no NUL byte (the callback gets a C
 * string). */
static int event_string(Rpc *r, const Doc *d, size_t ev, size_t index, const char *name, int non_empty,
                        const char **p, size_t *n)
{
    size_t i = obj_find(d, ev, name);
    char what[80];

    if (i == NONE || d->v[i].kind != J_STR || (non_empty && d->v[i].b == 0)) {
        (void)snprintf(what, sizeof what, "'%s' must be a %sstring", name, non_empty ? "non-empty " : "");
        return event_fail(r, index, what);
    }
    *p = d->pool.p + d->v[i].a;
    *n = d->v[i].b;
    if (*n > 0 && memchr(*p, '\0', *n) != NULL) {
        (void)snprintf(what, sizeof what, "'%s' must not contain a NUL byte", name);
        return event_fail(r, index, what);
    }
    return 1;
}

/* Checks the shape of one event and reads it. Returns 1, or 0 with the -32602 error in `r`. */
static int event_parse(Rpc *r, const Doc *d, size_t ev, size_t index, scryport_event *out, EventSrc *src)
{
    size_t ti, k;
    const char *t;
    size_t tn;

    memset(out, 0, sizeof *out);
    memset(src, 0, sizeof *src);
    if (d->v[ev].kind != J_OBJ) {
        return event_fail(r, index, "must be an object");
    }
    ti = obj_find(d, ev, "type");
    if (ti == NONE || d->v[ti].kind != J_STR) {
        return event_fail(r, index, "'type' must be a string");
    }
    t = d->pool.p + d->v[ti].a;
    tn = d->v[ti].b;
    for (k = 0; k < N_EVENT_TYPES; k++) {
        if (method_is(t, tn, EVENT_NAMES[k])) {
            break;
        }
    }
    if (k == N_EVENT_TYPES) {
        char before[64];

        (void)snprintf(before, sizeof before, "event %zu: unknown type '", index);
        rpc_fail_with(r, ERR_INVALID_PARAMS, before, t, tn, "'");
        return 0;
    }
    out->type = (scryport_event_type)(k + 1);
    switch (out->type) {
    case SCRYPORT_EVENT_POINTER_MOVE:
    case SCRYPORT_EVENT_POINTER_DOWN:
    case SCRYPORT_EVENT_POINTER_UP:
    case SCRYPORT_EVENT_WHEEL:
        if (!event_int(r, d, ev, index, "x", &out->x) || !event_int(r, d, ev, index, "y", &out->y)) {
            return 0;
        }
        if (out->type == SCRYPORT_EVENT_POINTER_DOWN || out->type == SCRYPORT_EVENT_POINTER_UP) {
            size_t bi = obj_find(d, ev, "button");
            const char *b = bi != NONE && d->v[bi].kind == J_STR ? d->pool.p + d->v[bi].a : NULL;
            size_t bn = b != NULL ? d->v[bi].b : 0;

            if (b != NULL && method_is(b, bn, "left")) {
                out->button = 1;
            } else if (b != NULL && method_is(b, bn, "middle")) {
                out->button = 2;
            } else if (b != NULL && method_is(b, bn, "right")) {
                out->button = 3;
            } else {
                return event_fail(r, index, "'button' must be left, middle or right");
            }
        } else if (out->type == SCRYPORT_EVENT_WHEEL) {
            if (!event_int(r, d, ev, index, "dx", &out->dx) || !event_int(r, d, ev, index, "dy", &out->dy)) {
                return 0;
            }
        }
        return 1;
    case SCRYPORT_EVENT_KEY_DOWN:
    case SCRYPORT_EVENT_KEY_UP:
        return event_string(r, d, ev, index, "key", 1, &src->key, &src->key_len);
    case SCRYPORT_EVENT_TEXT:
        return event_string(r, d, ev, index, "text", 0, &src->text, &src->text_len);
    }
    return event_fail(r, index, "unknown type");
}

static int m_dispatch(Rpc *r, const Doc *d, size_t params, Buf *out)
{
    Adapter *a = r->a;
    size_t arr = params != NONE ? obj_find(d, params, "events") : NONE;
    size_t e, index;
    Buf tmp = {NULL, 0, 0, 0};
    scryport_event ev;
    EventSrc src;

    if (arr == NONE || d->v[arr].kind != J_ARR || d->v[arr].count < 1 || d->v[arr].count > MAX_EVENTS) {
        return rpc_fail(r, ERR_INVALID_PARAMS, "'events' must be an array of 1 to 64 events");
    }
    /* Every event is checked before the first one is delivered. */
    for (e = d->v[arr].first, index = 0; e != NONE; e = d->v[e].next, index++) {
        if (!event_parse(r, d, e, index, &ev, &src)) {
            return r->code;
        }
    }
    for (e = d->v[arr].first, index = 0; e != NONE; e = d->v[e].next, index++) {
        int handled;

        (void)event_parse(r, d, e, index, &ev, &src);
        /* The callback gets NUL-terminated copies (the request's strings are not terminated). */
        tmp.len = 0;
        if (src.key != NULL) {
            buf_put(&tmp, src.key, src.key_len);
        } else if (src.text != NULL) {
            buf_put(&tmp, src.text, src.text_len);
        }
        buf_putc(&tmp, '\0');
        if (tmp.failed) {
            buf_free(&tmp);
            return rpc_oom(r);
        }
        if (src.key != NULL) {
            ev.key = tmp.p;
        } else if (src.text != NULL) {
            ev.text = tmp.p;
        }
        handled = a->dispatch(&ev, a->user) == 0;
        if (!handled) {
            char msg[100];

            (void)snprintf(msg, sizeof msg, "the application did not handle event %zu (%s)", index,
                           EVENT_NAMES[(size_t)ev.type - 1]);
            buf_free(&tmp);
            r->index = (int64_t)index;
            return rpc_fail(r, ERR_APP_FAILED, msg);
        }
    }
    buf_free(&tmp);
    buf_puts(out, "{\"frame\":");
    buf_u64(out, a->frame);
    buf_puts(out, ",\"events\":");
    buf_u64(out, (uint64_t)d->v[arr].count);
    buf_putc(out, '}');
    return 0;
}

/* ==== Log.subscribe and Log.entryAdded (doc/phase5.md section 6.4) =============================== */

static int m_subscribe(Rpc *r, Buf *out)
{
    Adapter *a = r->a;

    a->log_subscribed = 1; /* a second subscription changes nothing */
    buf_puts(out, "{\"frame\":");
    buf_u64(out, a->frame);
    buf_putc(out, '}');
    return 0;
}

static const char *const LOG_LEVELS[] = {"debug", "info", "warn", "error"};

void scryport_log(int level, const char *message)
{
    Adapter *a = &g_adapter;
    size_t len, keep;
    int cut = 0;
    LogEntry *e;
    char *msg;

    if (!a->active || !a->log_on || message == NULL) {
        return;
    }
    if (a->log_count >= MAX_LOG_QUEUE) {
        a->log_dropped++;
        return;
    }
    if (a->logq == NULL) {
        a->logq = calloc(MAX_LOG_QUEUE, sizeof *a->logq);
        if (a->logq == NULL) {
            a->log_dropped++;
            return;
        }
    }
    len = strlen(message);
    keep = len;
    if (len > MAX_LOG_MESSAGE) {
        /* Back up to the start of a UTF-8 sequence (at most 3 bytes, the longest tail of a valid
         * sequence), so the cut keeps whole characters and invalid input is not erased. */
        size_t back;

        keep = MAX_LOG_MESSAGE;
        for (back = 0; back < 3 && ((unsigned char)message[keep] & 0xC0) == 0x80; back++) {
            keep--;
        }
        cut = 1;
    }
    msg = malloc(keep + 4);
    if (msg == NULL) {
        a->log_dropped++;
        return;
    }
    if (keep > 0) {
        memcpy(msg, message, keep);
    }
    if (cut) {
        memcpy(msg + keep, "\xE2\x80\xA6", 3); /* U+2026 */
        keep += 3;
    }
    msg[keep] = '\0';
    e = &a->logq[(a->log_head + a->log_count) % MAX_LOG_QUEUE];
    e->level = level >= SCRYPORT_LOG_DEBUG && level <= SCRYPORT_LOG_ERROR ? level : SCRYPORT_LOG_INFO;
    e->frame = a->frame;
    e->dropped = a->log_dropped;
    e->msg = msg;
    e->len = keep;
    a->log_dropped = 0;
    a->log_count++;
}

/* Sends queued entries, oldest first: at most MAX_LOGS_PER_POLL, and none while LOG_BACKLOG_LIMIT bytes
 * or more are unsent, so the entries cannot fill the backlog that ends the connection. The check is
 * made before every entry, because one entry can be much larger than its message (escapes). */
static void emit_logs(Adapter *a)
{
    size_t sent;

    if (!a->log_subscribed) {
        return;
    }
    for (sent = 0; sent < MAX_LOGS_PER_POLL && a->log_count > 0 && a->active; sent++) {
        LogEntry *e = &a->logq[a->log_head];

        if (a->wbuf.len - a->wpos >= LOG_BACKLOG_LIMIT) {
            break;
        }
        buf_puts(&a->wbuf, "{\"jsonrpc\":\"2.0\",\"method\":\"Log.entryAdded\",\"params\":{\"frame\":");
        buf_u64(&a->wbuf, e->frame);
        buf_puts(&a->wbuf, ",\"level\":\"");
        buf_puts(&a->wbuf, LOG_LEVELS[e->level]);
        buf_puts(&a->wbuf, "\",\"message\":");
        put_json_string(&a->wbuf, e->msg, e->len);
        if (e->dropped > 0) {
            buf_puts(&a->wbuf, ",\"dropped\":");
            buf_u64(&a->wbuf, e->dropped);
        }
        buf_puts(&a->wbuf, "}}\n");
        free(e->msg);
        memset(e, 0, sizeof *e);
        a->log_head = (a->log_head + 1) % MAX_LOG_QUEUE;
        a->log_count--;
        if (a->wbuf.failed || a->wbuf.len - a->wpos > MAX_WRITE_BACKLOG) {
            connection_lost(a);
        }
    }
}

/* The request id as JSON text: a number keeps its text, a string is written again. False for an id
 * that is not a string, number or null. */
static int write_id(Buf *b, const Doc *d, size_t i)
{
    switch (d->v[i].kind) {
    case J_NUM:
        buf_put(b, d->s + d->v[i].a, d->v[i].b);
        return 1;
    case J_STR:
        put_json_string(b, d->pool.p + d->v[i].a, d->v[i].b);
        return 1;
    case J_NULL:
        buf_puts(b, "null");
        return 1;
    default:
        return 0;
    }
}

static void add_pending(Adapter *a, uint64_t due, const char *id, size_t id_len)
{
    Pending p;

    if (a->npending == a->cap_pending) {
        size_t nc = a->cap_pending != 0 ? a->cap_pending * 2 : 8;
        Pending *np = realloc(a->pending, nc * sizeof *np);
        if (np == NULL) {
            connection_lost(a);
            return;
        }
        a->pending = np;
        a->cap_pending = nc;
    }
    p.due = due;
    p.id_len = id_len;
    p.id = malloc(id_len + 1);
    if (p.id == NULL) {
        connection_lost(a);
        return;
    }
    memcpy(p.id, id, id_len);
    p.id[id_len] = '\0';
    a->pending[a->npending++] = p;
}

/* Handles one request line: validates it, and queues the response (a waitFrames response is queued
 * by a later poll). Notifications (no id) get no response. */
static void handle_line(Adapter *a, const char *line, size_t n)
{
    static const char null_id[] = "null";
    Doc d;
    Buf id = {NULL, 0, 0, 0};
    Buf res = {NULL, 0, 0, 0};
    Rpc r;
    size_t root, vj, mj, ij, pj, params = NONE;
    const char *id_json = null_id, *method;
    size_t id_len = 4, mlen;
    int rc, valid, has_id, id_ok = 1;

    r.a = a;
    r.code = 0;
    r.index = -1;
    memset(&r.msg, 0, sizeof r.msg);
    rc = doc_parse(&d, line, n, &root);
    if (rc != P_OK) {
        if (rc == P_SYNTAX) {
            send_error(a, null_id, 4, ERR_PARSE, "parse error", 11);
        } else if (rc == P_DEEP) {
            send_error(a, null_id, 4, ERR_INVALID_REQUEST, "invalid request", 15);
        } else {
            send_error(a, null_id, 4, ERR_INTERNAL, "out of memory", 13);
        }
        goto cleanup;
    }
    if (d.v[root].kind != J_OBJ) {
        send_error(a, null_id, 4, ERR_INVALID_REQUEST, "invalid request", 15);
        goto cleanup;
    }
    vj = obj_find(&d, root, "jsonrpc");
    mj = obj_find(&d, root, "method");
    ij = obj_find(&d, root, "id");
    pj = obj_find(&d, root, "params");
    valid = vj != NONE && d.v[vj].kind == J_STR && mem_eq(d.pool.p + d.v[vj].a, d.v[vj].b, "2.0", 3) &&
            mj != NONE && d.v[mj].kind == J_STR;
    has_id = ij != NONE;
    if (has_id) {
        id_ok = write_id(&id, &d, ij) && !id.failed;
        if (id_ok) {
            id_json = id.p;
            id_len = id.len;
        }
    }
    if (!valid || !id_ok) {
        send_error(a, id_json, id_len, ERR_INVALID_REQUEST, "invalid request", 15);
        goto cleanup;
    }
    if (!has_id) {
        goto cleanup; /* a notification gets no response */
    }
    if (pj != NONE) {
        if (d.v[pj].kind == J_OBJ) {
            params = pj;
        } else if (d.v[pj].kind != J_NULL) {
            send_error(a, id_json, id_len, ERR_INVALID_PARAMS, "params must be an object", 24);
            goto cleanup;
        }
    }
    method = d.pool.p + d.v[mj].a;
    mlen = d.v[mj].b;
    if (!implemented(a, method, mlen)) {
        rpc_fail_with(&r, ERR_METHOD_NOT_FOUND, "method not found: ", method, mlen, "");
        send_error(a, id_json, id_len, r.code, r.msg.p, r.msg.len);
        goto cleanup;
    }
    if (method_is(method, mlen, "Renderer.waitFrames")) {
        int64_t count = 0;
        size_t ci = params != NONE ? obj_find(&d, params, "count") : NONE;
        if (ci == NONE || !val_int(&d, ci, &count) || count < 1 || count > MAX_WAIT_FRAMES) {
            send_error(a, id_json, id_len, ERR_INVALID_PARAMS,
                       "'count' must be an integer from 1 to 600", 40);
            goto cleanup;
        }
        add_pending(a, a->frame + (uint64_t)count, id_json, id_len);
        goto cleanup;
    }

    if (method_is(method, mlen, "Application.getInfo")) {
        rc = m_info(&r, &res);
    } else if (method_is(method, mlen, "Runtime.getState")) {
        rc = m_state(&r, &res);
    } else if (method_is(method, mlen, "Scene.getTree")) {
        rc = m_tree(&r, &d, params, &res);
    } else if (method_is(method, mlen, "Scene.getNode")) {
        rc = m_node(&r, &d, params, &res);
    } else if (method_is(method, mlen, "Renderer.captureFrame")) {
        rc = m_capture(&r, &d, params, &res);
    } else if (method_is(method, mlen, "Input.dispatchEvent")) {
        rc = m_dispatch(&r, &d, params, &res);
    } else if (method_is(method, mlen, "Log.subscribe")) {
        rc = m_subscribe(&r, &res);
    } else {
        rc = m_metrics(&r, &res);
    }
    if (rc == 0 && res.failed) {
        rc = rpc_oom(&r);
    }
    if (rc != 0) {
        send_error_data(a, id_json, id_len, rc, r.msg.p != NULL ? r.msg.p : "", r.msg.len, r.index);
    } else {
        send_result(a, id_json, id_len, res.p, res.len);
    }

cleanup:
    doc_free(&d);
    buf_free(&id);
    buf_free(&res);
    buf_free(&r.msg);
}

/* Splits the received bytes into lines and handles each one. */
static void process_input(Adapter *a)
{
    while (a->active) {
        size_t avail = a->rbuf.len - a->rstart;
        const char *base, *nl;
        size_t i;

        if (avail == 0) {
            break;
        }
        base = a->rbuf.p + a->rstart;
        nl = memchr(base, '\n', avail);
        if (nl == NULL) {
            break;
        }
        i = (size_t)(nl - base);
        a->rstart += i + 1;
        if (i > MAX_LINE) {
            connection_lost(a);
            return;
        }
        if (i > 0) {
            handle_line(a, base, i);
        }
    }
    if (!a->active) {
        return;
    }
    if (a->rstart == a->rbuf.len) {
        a->rbuf.len = 0;
        a->rstart = 0;
    } else if (a->rstart > 0) {
        memmove(a->rbuf.p, a->rbuf.p + a->rstart, a->rbuf.len - a->rstart);
        a->rbuf.len -= a->rstart;
        a->rstart = 0;
    }
    if (a->rbuf.len > MAX_LINE) {
        connection_lost(a); /* an unterminated line over the cap */
    }
}

/* Answers the waitFrames requests whose frame has come. */
static void answer_due(Adapter *a)
{
    Buf body = {NULL, 0, 0, 0};
    size_t kept = 0, i;

    buf_puts(&body, "{\"frame\":");
    buf_u64(&body, a->frame);
    buf_putc(&body, '}');
    for (i = 0; i < a->npending; i++) {
        Pending p = a->pending[i];
        if (p.due > a->frame) {
            a->pending[kept++] = p;
            continue;
        }
        if (a->active && !body.failed) {
            send_result(a, p.id, p.id_len, body.p, body.len);
        }
        free(p.id);
    }
    a->npending = kept;
    buf_free(&body);
}

/* One frame of work without any I/O: count the frame, handle the received lines, answer the
 * waitFrames requests that are due. `interval_ms` is the time since the previous poll. */
static void poll_core(Adapter *a, double interval_ms, int has_interval)
{
    if (!a->active) {
        return;
    }
    a->frame += 1;
    if (has_interval) {
        a->intervals[a->next_slot] = interval_ms;
        a->next_slot = (a->next_slot + 1) % METRIC_WINDOW;
        if (a->n_intervals < METRIC_WINDOW) {
            a->n_intervals++;
        }
    }
    process_input(a);
    if (a->active) {
        answer_due(a);
    }
    if (a->active) {
        emit_logs(a);
    }
}

/* ---- the public API ---- */

void scryport_shutdown(void)
{
    if (g_busy) {
        return;
    }
    connection_lost(&g_adapter);
    adapter_release(&g_adapter);
    memset(&g_adapter, 0, sizeof g_adapter);
    g_adapter.fd = -1;
}

void scryport_init(const scryport_config *config)
{
    scryport_config empty;
    int fd;

    if (g_busy) {
        return;
    }
    scryport_shutdown();
    memset(&empty, 0, sizeof empty);
    if (config == NULL) {
        config = &empty;
    }
    fd = connect_from_env();
    if (fd == -1) {
        return;
    }
    g_adapter.app_name = copy_string(config->app_name);
    g_adapter.app_version = copy_string(config->app_version);
    if (g_adapter.app_name == NULL || g_adapter.app_version == NULL) {
        close(fd);
        adapter_release(&g_adapter);
        return;
    }
    g_adapter.fd = fd;
    g_adapter.state = config->state;
    g_adapter.scene = config->scene;
    g_adapter.metrics = config->metrics;
    g_adapter.capture = config->capture;
    g_adapter.dispatch = config->dispatch;
    g_adapter.log_on = config->log != 0;
    g_adapter.user = config->user;
    g_adapter.active = 1;
}

void scryport_poll(void)
{
    Adapter *a = &g_adapter;
    struct timespec now;
    double interval = 0;
    int has_interval = 0;

    if (g_busy || !a->active) {
        return;
    }
    g_busy = 1;
    if (clock_gettime(CLOCK_MONOTONIC, &now) == 0) {
        if (a->have_tick) {
            interval = (double)(now.tv_sec - a->last_tick.tv_sec) * 1000.0 +
                       (double)(now.tv_nsec - a->last_tick.tv_nsec) / 1e6;
            has_interval = 1;
        }
        a->last_tick = now;
        a->have_tick = 1;
    }
    read_socket(a);
    poll_core(a, interval, has_interval);
    if (a->active) {
        flush_socket(a);
    }
    if (!a->active) {
        adapter_release(a);
    }
    g_busy = 0;
}

#endif /* SCRYPORT_ADAPTER */
