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
 * Usage: scryport-c-fixture [--title TITLE]
 */
#define _POSIX_C_SOURCE 200809L /* nanosleep */

#include "scryport.h"

#include <X11/Xlib.h>
#include <X11/Xutil.h>
#include <X11/Xatom.h>

#include <stdio.h>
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

static void handle(app *a, const XEvent *event, int *dirty) {
    switch (event->type) {
    case Expose:
        *dirty = 1;
        break;
    case ButtonPress:
        if (event->xbutton.button == Button1) {
            a->clicks++;
            a->selected = box_at(event->xbutton.x, event->xbutton.y);
            *dirty = 1;
        }
        break;
    default:
        break;
    }
}

int main(int argc, char **argv) {
    const char *title = "scryport-c-fixture";
    for (int i = 1; i < argc; i++) {
        if (strcmp(argv[i], "--title") == 0 && i + 1 < argc) {
            title = argv[++i];
        } else {
            fprintf(stderr, "usage: scryport-c-fixture [--title TITLE]\n");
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
    scryport_init(&config);

    /* The program ends when the supervisor stops it (SIGTERM, default action). */
    for (;;) {
        int dirty = 0;
        while (XPending(a.display) > 0) {
            XEvent event;
            XNextEvent(a.display, &event);
            handle(&a, &event, &dirty);
        }
        if (dirty) {
            draw(&a);
        }
        XFlush(a.display);
        scryport_poll();
        struct timespec pause = {0, 16 * 1000 * 1000};
        nanosleep(&pause, NULL);
    }
}
