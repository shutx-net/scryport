/*
 * scryport-c-fixture: a small Xlib application with the scryport C adapter embedded.
 *
 * It opens a 640x480 window with four coloured boxes. A left click selects the box under the
 * pointer (a click outside the boxes clears the selection) and every left click is counted. The
 * adapter reports the state ({selected, clicks}), the scene (a panel with the four boxes) and one
 * extra metric, so that `scryport inspect` and `scryport wait frames` can be tried against a C
 * program, and the integration tests (tests/c_adapter.rs) can check them against real pixels.
 *
 * The program is plain C11 with libc, Xlib and adapters/c/scryport.h. It draws with the core X11
 * requests only (no fonts) and uses the 24-bit TrueColor default visual of Xvfb, so the pixel
 * values are 0xRRGGBB.
 *
 * With --ext the adapter also offers the optional methods of Phase 5 (doc/phase5.md section 9.2):
 * Renderer.captureFrame (the window read back with XGetImage), Input.dispatchEvent (a pointer_down
 * of the left button acts like a click, Escape clears the selection) and Log.subscribe ("started",
 * "selected box-<i>", "selection cleared"). Without it the program is unchanged.
 *
 * Usage: scryport-c-fixture [--title TITLE] [--ext]
 */
#define _POSIX_C_SOURCE 200809L /* nanosleep */

#include "scryport.h"

#include <X11/Xlib.h>
#include <X11/Xutil.h>
#include <X11/Xatom.h>

#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#define WIDTH 640
#define HEIGHT 480
#define BACKGROUND 0x202020UL
#define SELECTION 0xFFFFFFUL
#define BORDER 6
#define BOX_COUNT 4
#define BOX_TOP 180
#define BOX_SIZE 120

static const unsigned long box_color[BOX_COUNT] = {0xE53935UL, 0x43A047UL, 0x1E88E5UL, 0xFDD835UL};
static const char *const box_label[BOX_COUNT] = {"red", "green", "blue", "yellow"};

typedef struct app {
    Display *display;
    Window window;
    GC gc;
    int selected; /* the index of the selected box, or -1 */
    long clicks;
    int dirty; /* the window has to be drawn again */
} app;

static int box_left(int i) { return 40 + 150 * i; }

/* The box at (x, y), or -1. */
static int box_at(int x, int y) {
    for (int i = 0; i < BOX_COUNT; i++) {
        if (x >= box_left(i) && x < box_left(i) + BOX_SIZE && y >= BOX_TOP &&
            y < BOX_TOP + BOX_SIZE) {
            return i;
        }
    }
    return -1;
}

/* Select box `i` (or none, -1) and log a change of the selection. */
static void select_box(app *a, int i) {
    int changed = i != a->selected;
    a->selected = i;
    a->dirty = 1;
    if (changed) {
        if (i >= 0) {
            char message[32];
            snprintf(message, sizeof message, "selected box-%d", i);
            scryport_log(SCRYPORT_LOG_INFO, message);
        } else {
            scryport_log(SCRYPORT_LOG_INFO, "selection cleared");
        }
    }
}

static void fill(const app *a, unsigned long pixel, int x, int y, int width, int height) {
    XSetForeground(a->display, a->gc, pixel);
    XFillRectangle(a->display, a->window, a->gc, x, y, (unsigned)width, (unsigned)height);
}

static void draw(const app *a) {
    fill(a, BACKGROUND, 0, 0, WIDTH, HEIGHT);
    for (int i = 0; i < BOX_COUNT; i++) {
        int x = box_left(i);
        fill(a, box_color[i], x, BOX_TOP, BOX_SIZE, BOX_SIZE);
        if (i == a->selected) {
            /* A white frame of BORDER pixels inside the box. */
            fill(a, SELECTION, x, BOX_TOP, BOX_SIZE, BORDER);
            fill(a, SELECTION, x, BOX_TOP + BOX_SIZE - BORDER, BOX_SIZE, BORDER);
            fill(a, SELECTION, x, BOX_TOP, BORDER, BOX_SIZE);
            fill(a, SELECTION, x + BOX_SIZE - BORDER, BOX_TOP, BORDER, BOX_SIZE);
        }
    }
}

/* Runtime.getState: {"selected": "box-<i>" or null, "clicks": N}. */
static int write_state(scryport_json *out, void *user) {
    const app *a = user;
    char id[16];
    scryport_json_object_begin(out);
    scryport_json_key(out, "selected");
    if (a->selected >= 0) {
        snprintf(id, sizeof id, "box-%d", a->selected);
        scryport_json_string(out, id);
    } else {
        scryport_json_null(out);
    }
    scryport_json_key(out, "clicks");
    scryport_json_int(out, a->clicks);
    scryport_json_object_end(out);
    return 0;
}

/* Scene.getTree and Scene.getNode: the panel and, inside it, the four boxes. */
static void write_scene(scryport_scene *scene, void *user) {
    const app *a = user;
    scryport_rect panel = {0, 0, WIDTH, HEIGHT};
    if (scryport_node(scene, "panel", "panel", "panel", 1, &panel, BOX_COUNT) == 0 ||
        scryport_skip_children(scene)) {
        return;
    }
    scryport_begin_children(scene);
    for (int i = 0; i < BOX_COUNT; i++) {
        char id[16];
        char color[8];
        scryport_rect bounds = {box_left(i), BOX_TOP, BOX_SIZE, BOX_SIZE};
        snprintf(id, sizeof id, "box-%d", i);
        int more = scryport_node(scene, id, "box", box_label[i], 1, &bounds, 0);
        /* NULL when the node is not part of the answer: no need to compute its props. */
        scryport_json *props = scryport_node_props(scene);
        if (props != NULL) {
            snprintf(color, sizeof color, "#%06lx", box_color[i]);
            scryport_json_object_begin(props);
            scryport_json_key(props, "selected");
            scryport_json_bool(props, i == a->selected);
            scryport_json_key(props, "color");
            scryport_json_string(props, color);
            scryport_json_object_end(props);
        }
        if (more == 0) {
            break; /* the request has been answered completely */
        }
    }
    scryport_end_children(scene);
}

/* Renderer.getMetrics: one application-defined metric. */
static int write_metrics(scryport_json *extra, void *user) {
    (void)user;
    scryport_json_key(extra, "boxes");
    scryport_json_int(extra, BOX_COUNT);
    return 0;
}

/* Renderer.captureFrame (--ext): the window as RGBA8, read back with XGetImage. */
static int capture(scryport_frame *frame, void *user) {
    app *a = user;
    if (a->dirty) {
        draw(a);
        a->dirty = 0;
    }
    XSync(a->display, False);
    XImage *image = XGetImage(a->display, a->window, 0, 0, WIDTH, HEIGHT, AllPlanes, ZPixmap);
    if (image == NULL) {
        return 1;
    }
    unsigned char *rgba = malloc((size_t)WIDTH * HEIGHT * 4);
    if (rgba == NULL) {
        XDestroyImage(image);
        return 1;
    }
    for (int y = 0; y < HEIGHT; y++) {
        for (int x = 0; x < WIDTH; x++) {
            unsigned long pixel = XGetPixel(image, x, y);
            unsigned char *p = rgba + ((size_t)y * WIDTH + (size_t)x) * 4;
            p[0] = (unsigned char)((pixel >> 16) & 0xFF);
            p[1] = (unsigned char)((pixel >> 8) & 0xFF);
            p[2] = (unsigned char)(pixel & 0xFF);
            p[3] = 255;
        }
    }
    int result = scryport_frame_rgba(frame, WIDTH, HEIGHT, (ptrdiff_t)WIDTH * 4, rgba);
    free(rgba);
    XDestroyImage(image);
    return result == 0 ? 0 : 1;
}

/* Input.dispatchEvent (--ext): 0 when handled, 1 when not. */
static int dispatch(const scryport_event *event, void *user) {
    app *a = user;
    switch (event->type) {
    case SCRYPORT_EVENT_POINTER_DOWN:
        if (event->button != 1) {
            return 1;
        }
        a->clicks++;
        select_box(a, box_at(event->x, event->y));
        return 0;
    case SCRYPORT_EVENT_POINTER_MOVE:
    case SCRYPORT_EVENT_POINTER_UP:
        return 0;
    case SCRYPORT_EVENT_KEY_DOWN:
        if (event->key != NULL && strcmp(event->key, "Escape") == 0) {
            select_box(a, -1);
            return 0;
        }
        return 1;
    default:
        return 1;
    }
}

static void handle(app *a, const XEvent *event) {
    switch (event->type) {
    case Expose:
        a->dirty = 1;
        break;
    case ButtonPress:
        if (event->xbutton.button == Button1) {
            a->clicks++;
            select_box(a, box_at(event->xbutton.x, event->xbutton.y));
        }
        break;
    default:
        break;
    }
}

int main(int argc, char **argv) {
    const char *title = "scryport-c-fixture";
    int ext = 0;
    for (int i = 1; i < argc; i++) {
        if (strcmp(argv[i], "--title") == 0 && i + 1 < argc) {
            title = argv[++i];
        } else if (strcmp(argv[i], "--ext") == 0) {
            ext = 1;
        } else {
            fprintf(stderr, "usage: scryport-c-fixture [--title TITLE] [--ext]\n");
            return 2;
        }
    }

    app a = {0};
    a.selected = -1;
    a.display = XOpenDisplay(NULL);
    if (a.display == NULL) {
        fprintf(stderr, "scryport-c-fixture: cannot open the X display\n");
        return 1;
    }
    int screen = DefaultScreen(a.display);
    a.window = XCreateSimpleWindow(a.display, RootWindow(a.display, screen), 0, 0, WIDTH, HEIGHT, 0,
                                   0, BACKGROUND);
    XStoreName(a.display, a.window, title);
    Atom net_wm_name = XInternAtom(a.display, "_NET_WM_NAME", False);
    Atom utf8 = XInternAtom(a.display, "UTF8_STRING", False);
    XChangeProperty(a.display, a.window, net_wm_name, utf8, 8, PropModeReplace,
                    (const unsigned char *)title, (int)strlen(title));
    XClassHint hint = {"scryport-c-fixture", "ScryportCFixture"};
    XSetClassHint(a.display, a.window, &hint);
    a.gc = XCreateGC(a.display, a.window, 0, NULL);
    XSelectInput(a.display, a.window, ExposureMask | ButtonPressMask | KeyPressMask);
    XMapWindow(a.display, a.window);
    draw(&a);
    XFlush(a.display);

    scryport_config config = {0};
    config.app_name = "scryport-c-fixture";
    config.app_version = "0.1.0";
    config.state = write_state;
    config.scene = write_scene;
    config.metrics = write_metrics;
    config.user = &a;
    if (ext) {
        config.capture = capture;
        config.dispatch = dispatch;
        config.log = 1;
    }
    scryport_init(&config);
    if (ext) {
        scryport_log(SCRYPORT_LOG_INFO, "started");
    }

    /* The program ends when the supervisor stops it (SIGTERM, default action). */
    for (;;) {
        while (XPending(a.display) > 0) {
            XEvent event;
            XNextEvent(a.display, &event);
            handle(&a, &event);
        }
        if (a.dirty) {
            draw(&a);
            a.dirty = 0;
        }
        XFlush(a.display);
        scryport_poll();
        if (a.dirty) { /* a dispatched event changed the state */
            draw(&a);
            a.dirty = 0;
            XFlush(a.display);
        }
        struct timespec pause = {0, 16 * 1000 * 1000};
        nanosleep(&pause, NULL);
    }
}
