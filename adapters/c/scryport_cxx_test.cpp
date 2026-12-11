// Proves that scryport.h compiles as C++17 and that every C symbol links. The adapter stays inert
// (SCRYPORT_DEBUG_SOCKET is unset), so the callbacks are never called; they only have to compile.

#include "scryport.h"

#include <cstdint>
#include <cstdio>
#include <cstdlib>

static int write_state(scryport_json* out, void* user)
{
    int* counter = static_cast<int*>(user);
    scryport_json_object_begin(out);
    scryport_json_key(out, "counter");
    scryport_json_int(out, *counter);
    scryport_json_key(out, "big");
    scryport_json_uint(out, UINT64_C(18446744073709551615));
    scryport_json_key(out, "ratio");
    scryport_json_double(out, 0.5);
    scryport_json_key(out, "ok");
    scryport_json_bool(out, 1);
    scryport_json_key(out, "name");
    scryport_json_string(out, "cxx");
    scryport_json_key(out, "none");
    scryport_json_null(out);
    scryport_json_key(out, "list");
    scryport_json_array_begin(out);
    scryport_json_int(out, 1);
    scryport_json_array_end(out);
    scryport_json_key(out, "raw");
    const char raw[] = "{\"a\": [1, 2]}";
    scryport_json_raw(out, raw, sizeof raw - 1);
    scryport_json_object_end(out);
    return 0;
}

static void write_scene(scryport_scene* scene, void*)
{
    const scryport_rect bounds = {0, 0, 640, 480};
    scryport_node(scene, "root", "panel", "Root", 1, &bounds, 1);
    if (scryport_json* props = scryport_node_props(scene)) {
        scryport_json_object_begin(props);
        scryport_json_object_end(props);
    }
    if (scryport_skip_children(scene)) {
        return;
    }
    scryport_begin_children(scene);
    scryport_node(scene, "child", "box", nullptr, 1, nullptr, -1);
    scryport_end_children(scene);
}

static int write_metrics(scryport_json* extra, void*)
{
    scryport_json_key(extra, "boxes");
    scryport_json_int(extra, 4);
    return 0;
}

static int capture_frame(scryport_frame* frame, void*)
{
    static const unsigned char pixels[2 * 2 * 4] = {};
    return scryport_frame_rgba(frame, 2, 2, 8, pixels);
}

int main()
{
    unsetenv("SCRYPORT_DEBUG_SOCKET");

    int counter = 7;
    scryport_config config = {};
    config.app_name = "cxx";
    config.app_version = "0.0.1";
    config.state = write_state;
    config.scene = write_scene;
    config.metrics = write_metrics;
    config.user = &counter;
    config.capture = capture_frame;
    config.dispatch = [](const scryport_event* event, void* user) -> int {
        int* count = static_cast<int*>(user);
        if (event->type == SCRYPORT_EVENT_KEY_DOWN && event->key == nullptr) {
            return 1;
        }
        *count += 1;
        return 0;
    };
    config.log = 1;

    scryport_init(&config);
    scryport_log(SCRYPORT_LOG_INFO, "inert: nothing is connected");
    scryport_log(SCRYPORT_LOG_ERROR, nullptr);
    scryport_poll();
    scryport_poll();

    // The scene and writer functions tolerate NULL, so they can be called without a request.
    scryport_scene* no_scene = nullptr;
    scryport_json* no_writer = nullptr;
    const scryport_rect bounds = {1, 2, 3, 4};
    if (scryport_node(no_scene, "id", "type", nullptr, 1, &bounds, -1) != 0 ||
        scryport_node_props(no_scene) != nullptr || scryport_skip_children(no_scene) != 1) {
        return 1;
    }
    scryport_begin_children(no_scene);
    scryport_end_children(no_scene);
    scryport_json_object_begin(no_writer);
    scryport_json_object_end(no_writer);
    scryport_json_array_begin(no_writer);
    scryport_json_array_end(no_writer);
    scryport_json_key(no_writer, "k");
    scryport_json_string(no_writer, "v");
    scryport_json_int(no_writer, -1);
    scryport_json_uint(no_writer, 1);
    scryport_json_double(no_writer, 1.5);
    scryport_json_bool(no_writer, 0);
    scryport_json_null(no_writer);
    scryport_json_raw(no_writer, "null", 4);

    // Without a request there is no frame; the call must be refused, not crash.
    if (scryport_frame_rgba(nullptr, 1, 1, 4, "abcd") != -1) {
        return 1;
    }
    const scryport_event event = {SCRYPORT_EVENT_TEXT, 0, 0, 0, 0, 0, nullptr, "x"};
    if (event.type != SCRYPORT_EVENT_TEXT || SCRYPORT_LOG_WARN != 2) {
        return 1;
    }

    scryport_shutdown();
    scryport_shutdown();

    std::printf("scryport_cxx_test: ok (%s %s)\n", SCRYPORT_C_ADAPTER_NAME, SCRYPORT_C_ADAPTER_VERSION);
    return 0;
}
