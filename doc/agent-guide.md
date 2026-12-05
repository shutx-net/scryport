# scryport agent guide

This guide is for AI coding agents. It is everything you need to launch a GUI application on an isolated virtual display, look at it, drive it with mouse and keyboard, and inspect its logs and exit status, using only the `scryport` CLI.

## 1. What scryport is

scryport runs a Linux X11 application, unchanged, on its own private Xvfb display and lets you control it from the shell.

- Each session has its own Xvfb display. Nothing is ever drawn on the host display, even when `DISPLAY` or `WAYLAND_DISPLAY` is set in your environment.
- Every command prints exactly one JSON object on stdout. Success is `{"ok": true, ...}`; failure is `{"ok": false, "error": {...}}` (see section 8). stderr is empty unless you pass `--verbose`.
- The exit code is 0 on success and non-zero on failure. Branch on `error.code`, not on the exit code alone.
- There is no window manager. Windows appear at the position and size the application chose (usually top-left).
- All times are in milliseconds, except `launch --idle-timeout` (seconds).

## 2. Setup

Requirements: Linux with `Xvfb` on PATH (plus `xkbcomp` and the X keyboard data that Xvfb needs). OpenGL applications need Mesa's software renderer; scryport sets `LIBGL_ALWAYS_SOFTWARE=1` for the application automatically.

From a checkout of the repository:

```bash
nix develop                  # provides Rust, Xvfb and the Mesa software renderer
cargo build --release        # binary: target/release/scryport
# or, without a dev shell:
nix build                    # binary: result/bin/scryport
```

Run `scryport` from the dev shell, or put the binary on your PATH. All examples below assume `scryport` is on PATH. `scryport --help` and `scryport <command> --help` print the usage as JSON (`{"ok": true, "help": "..."}`).

## 3. Core workflow

Launch, look, act, look again, check logs and status, stop. This is the whole loop; the example uses `$APP` for the application command and writes screenshots to files you can open.

```bash
scryport launch --width 800 --height 600 -- $APP
scryport screenshot --output before.png
scryport click 400 300
scryport wait stable
scryport screenshot --output after.png
scryport key ctrl+s
scryport logs --tail 5
scryport status
scryport stop
```

Typical output of the first three commands:

```json
{"ok":true,"session":"default","display":":2","pid":377012,"window":{"id":"0x400000","x":0,"y":0,"width":640,"height":480},"session_dir":"/tmp/scryport/default"}
{"ok":true,"session":"default","path":"/work/before.png","width":800,"height":600,"origin":{"x":0,"y":0},"window":null}
{"ok":true,"session":"default","position":{"x":400,"y":300},"button":"left","count":1}
```

Notes:

- `launch` waits until the application's first window is visible, so you can take a screenshot right after it returns. `window` is the main window (`null` with `--no-wait`).
- Read the screenshot PNG with your image viewing tool to see the screen. The screenshot is the whole virtual screen (800x600 here), not just the window.
- After each input, wait for the application to react: `wait stable` returns when the screen has stopped changing; if the application animates continuously use a fixed `sleep` instead (section 7).
- Always finish with `scryport stop`. It kills the application, Xvfb and the supervisor, and removes the session directory.

## 4. Command reference

Global flags (accepted by every command): `--session NAME`, `--timeout MS`, `--verbose`.

Default `--timeout`: 10000 for `launch` and `wait ...`, 5000 for everything else. When the deadline passes the command returns `timeout` (exit 4). It never hangs.

### launch

```
scryport launch [--replace] [--width 1280] [--height 800] [--env KEY=VALUE]... [--cwd DIR]
                [--no-wait] [--idle-timeout 1800] [--session NAME] [--timeout MS] -- <command> [args...]
```

Creates the session and starts the application. The screen is `--width` x `--height` (default 1280x800), 24-bit, 96 DPI, US keyboard layout. Everything after `--` is the application command (it must be an executable path or on PATH). `--env` adds or overrides environment variables for the application (repeatable). Without `--no-wait`, `launch` returns when the first window is visible; if the application exits first you get `app_exited` and no session is left behind. If a session of the same name exists you get `session_exists` unless you pass `--replace`.

```json
{"ok":true,"session":"default","display":":2","pid":377012,"window":{"id":"0x400000","x":0,"y":0,"width":640,"height":480},"session_dir":"/tmp/sp9x/scryport/default"}
```

### status

Session and application state. `state` is `starting`, `running` or `exited`; `app.exit_code` and `app.signal` are `null` until the application has exited. Works in every state.

```json
{"ok":true,"session":"default","state":"running","display":":2","width":800,"height":600,"supervisor_pid":377004,"xvfb_pid":377005,"app":{"pid":377012,"command":["./app"],"exit_code":null,"signal":null},"window":{"id":"0x400000","x":0,"y":0,"width":640,"height":480},"session_dir":"/tmp/sp9x/scryport/default","logs":{"stdout":"/tmp/sp9x/scryport/default/app.stdout.log","stderr":"/tmp/sp9x/scryport/default/app.stderr.log","stdout_truncated":false,"stderr_truncated":false},"idle_timeout_s":1800,"started_at_ms":1796503867135}
```

### sessions

Lists all sessions of the current user: `{"ok":true,"sessions":[{"session","state","display","pid","supervisor_pid","command","session_dir","started_at_ms"}]}`.

### stop

`scryport stop [--all]`. Stops the session (or every session with `--all`) and removes its files. Returns `{"ok":true,"session":"default","stopped":true}`; with `--all`: `{"ok":true,"stopped":["b","default"]}`.

### logs

`scryport logs [--stream stdout|stderr] [--tail N]` returns the last N lines (default 50) of the application's output. Without `--stream` both streams are returned. Each log is capped at 16 MiB (`truncated` tells you when older output was dropped). Works after the application has exited.

```json
{"ok":true,"session":"default","stdout":{"path":"/tmp/sp9x/scryport/default/app.stdout.log","lines":["..."],"truncated":false},"stderr":{"path":"/tmp/sp9x/scryport/default/app.stderr.log","lines":[],"truncated":false}}
```

### windows

Lists top-level windows (id, title, class, geometry, `visible`, `focused`, `main`, `override_redirect`). Window ids are strings such as `"0x400000"`, accepted by `--window`.

```json
{"ok":true,"session":"default","windows":[{"id":"0x400000","title":"demo","class":"ScryportEcho","instance":"scryport-echo","x":0,"y":0,"width":640,"height":480,"visible":true,"focused":true,"main":true,"override_redirect":false}]}
```

The main window is the first normal (not override-redirect) top-level window that was shown. Menus and tooltips are never the main window.

### resize

`scryport resize WIDTH HEIGHT [--window ID]` resizes a window (default: the main window). Returns the window's new geometry: `{"ok":true,"session":"default","window":{"id":"0x400000","x":0,"y":0,"width":640,"height":480}}`. The application must handle the resize itself; there is no window manager.

### screenshot

`scryport screenshot [--output PATH] [--window ID]` saves a PNG of the whole screen, or of one window with `--window`. `--output` must be a path in an existing directory. Without `--output` the file goes to `<session_dir>/shots/0001.png`, `0002.png`, ... and is deleted by `stop`; use `--output` for anything you want to keep.

```json
{"ok":true,"session":"default","path":"/work/before.png","width":800,"height":600,"origin":{"x":0,"y":0},"window":null}
```

`origin` is the screen position of the image's top-left pixel (nonzero for a window crop); `window` is the window id or `null`.

### move, click, drag, scroll

```
scryport move X Y [--window ID]
scryport click X Y [--button left|middle|right] [--count N] [--hold-ms 50] [--window ID]
scryport drag X1 Y1 X2 Y2 [--button left|middle|right] [--duration-ms 300] [--window ID]
scryport scroll up|down|left|right [--count 1] [--at X,Y] [--window ID]
```

- `click --count 2` is a double click. The mouse button is held for `--hold-ms` (default 50) because some applications poll input once per frame and would miss a shorter click.
- `drag` presses at the start point, moves in small steps over `--duration-ms` (default 300), and releases at the end point.
- `scroll` counts wheel clicks. Without `--at` it scrolls at the current pointer position. `--window` on `scroll` requires `--at`.
- `click` also moves keyboard focus to the window under the pointer.

Sample responses:

```json
{"ok":true,"session":"default","position":{"x":100,"y":100}}
{"ok":true,"session":"default","position":{"x":400,"y":300},"button":"left","count":1}
{"ok":true,"session":"default","from":{"x":100,"y":100},"to":{"x":200,"y":200},"button":"left","duration_ms":300}
{"ok":true,"session":"default","direction":"down","count":3,"position":{"x":400,"y":300}}
```

`position`, `from` and `to` are always screen coordinates (after any `--window` offset). A point outside the screen returns `out_of_bounds` without sending anything.

### key

`scryport key COMBO [--hold-ms 50]` presses and releases a key or combination. Hold longer for continuous actions: `key w --hold-ms 500` holds W for half a second. See section 6 for the syntax.

```json
{"ok":true,"session":"default","key":"ctrl+s"}
```

### type

`scryport type TEXT` types printable ASCII text, one character at a time. It does not press Enter. `{"ok":true,"session":"default","typed":5}` where `typed` is the character count. Each character takes about 20 ms, so with the default `--timeout 5000` only about 250 characters fit; for longer text pass a larger `--timeout` (for example `--timeout 30000`) or split it into several `type` calls. If the timeout is hit, everything pressed is released and `timeout` is returned.

### wait

```
scryport wait window [--title REGEX]
scryport wait stable [--quiet-ms 300] [--window ID]
scryport wait exit
```

```json
{"ok":true,"session":"default","window":{"id":"0x400000","x":0,"y":0,"width":640,"height":480}}
{"ok":true,"session":"default","elapsed_ms":334}
{"ok":true,"session":"default","exit_code":3,"signal":null}
```

See section 7. `wait exit` is the only wait that also works after the application has exited.

### version

`{"ok":true,"version":"0.1.0","protocol":1}`.

## 5. Coordinates

- Coordinates are pixels with the origin at the top-left of the screen. A full-screen screenshot (no `--window`) maps 1:1 to these coordinates: pixel (x, y) in the PNG is where `click x y` lands. Screenshots are never scaled.
- With `--window ID`, `move`, `click`, `drag` and `scroll --at` interpret coordinates relative to that window's top-left corner. `screenshot --window ID` crops to the window and reports its screen position in `origin`; to click something you see at pixel (px, py) of that crop, either use `click px py --window ID` or `click origin.x+px origin.y+py`.
- Windows are not necessarily at (0, 0) and not necessarily the size of the screen: the 800x600 screen above holds a 640x480 window. Read geometry from `windows` or the `launch` response.
- A target outside the screen returns `out_of_bounds` with `details` `{x, y, screen:{width,height}}`.

## 6. Keys and text

`key` takes `modifier+modifier+key`:

- Modifiers: `ctrl`, `shift`, `alt`, `super` (case-insensitive).
- The final key is an X keysym name: `a`, `A`, `1`, `Return`, `Escape`, `Tab`, `BackSpace`, `Delete`, `space`, `Left`, `Right`, `Up`, `Down`, `Home`, `End`, `Page_Up`, `F1`...`F12`. Aliases `enter` and `esc` work. Names are case-sensitive for keysyms; modifiers are not.
- Examples: `ctrl+s`, `shift+Tab`, `alt+F4`, `ctrl+shift+z`, `Return`.
- An unknown name returns `unknown_key` and sends nothing.

`type` accepts only printable ASCII (0x20 to 0x7E). If any character is outside that range, nothing is typed and you get `unsupported_character` (with `details.index` and `details.codepoint`). Use `key Return` for a newline and `key Tab` for a tab. Typing goes to the focused window; `click` the target widget first if the application needs it.

## 7. Waiting

- `wait window [--title REGEX]` waits until a visible top-level window (whose title matches the regular expression, if given) exists. Use it with `launch --no-wait`, or for windows opened later (dialogs). Returns `timeout` if none appears.
- `wait stable [--quiet-ms 300] [--window ID]` waits until the screen (or one window) has not changed for `--quiet-ms`. Use it after input before taking a screenshot. It never succeeds on an application that animates continuously (a game loop, a spinner): it returns `timeout` after `--timeout`. In that case do not retry; use a fixed delay with the shell's `sleep` (for example `sleep 1`) and take the screenshot.
- `wait exit` waits for the application to exit and returns `exit_code` (`null` when killed by a signal, then `signal` is the signal number).

## 8. Errors

On failure stdout is `{"ok":false,"error":{"code","message","hint"?,"details"?}}`. `hint` suggests the next step; `details` carries machine-readable data.

| error.code | exit | Meaning and what to do |
| --- | --- | --- |
| `usage` | 2 | Bad arguments. Read `message` and `scryport <command> --help`. |
| `out_of_bounds` | 2 | Coordinates outside the screen. Check `details.screen` and your coordinates. |
| `unknown_key` | 2 | Key name not known. Use keysym names (section 6). |
| `unsupported_character` | 2 | `type` got a non-ASCII or control character. Use `key` for Return/Tab. |
| `session_not_found` | 3 | No session with this name. Run `launch`, or check `--session` / `SCRYPORT_SESSION`. |
| `session_exists` | 3 | `launch` on an existing session. Use `stop`, `--replace`, or another `--session`. |
| `timeout` | 4 | Deadline passed. For `launch` use a larger `--timeout` or `--no-wait` plus `wait window`; for `wait stable` use `sleep`; for `type` see section 4. |
| `app_exited` | 5 | The application exited while you were waiting (during `launch` or a wait). `details` has `exit_code`, `signal`, `stderr_tail`. For `launch` the session is gone; fix the app and relaunch. |
| `app_not_running` | 5 | The application has already exited; input, screenshot and wait commands cannot work. `details` has `exit_code`, `signal`, `stderr_tail`. Use `logs`/`status`, then `stop` and relaunch. |
| `dependency_missing` | 1 | Xvfb (or a helper) not found. Install it or use `nix develop`. |
| `display_start_failed` | 1 | Xvfb did not start. `details.xvfb_log_tail` has its log. |
| `display_lost` | 1 | Xvfb died and the session was torn down. Relaunch. |
| `app_start_failed` | 1 | The command could not be started (not found, not executable). |
| `window_not_found` | 1 | Unknown or invisible `--window` id, or no main window. List ids with `windows`. |
| `version_mismatch` | 1 | CLI and supervisor binaries differ. `stop` the session with the matching binary and relaunch. |
| `internal` | 1 | Unexpected failure. Retry once; include `message` in a bug report. |

Examples:

```json
{"ok":false,"error":{"code":"out_of_bounds","message":"point (5000, 5000) is outside the 800x600 screen","hint":"coordinates are screen pixels from the top-left; with --window they are relative to that window","details":{"x":5000,"y":5000,"screen":{"width":800,"height":600}}}}
{"ok":false,"error":{"code":"app_not_running","message":"the application is not running","hint":"check the log with: scryport logs","details":{"exit_code":3,"signal":null,"stderr_tail":"scryport-echo: exiting with 3"}}}
```

## 9. Sessions

- A session is named. The default is `default`; choose another with `--session NAME` or the `SCRYPORT_SESSION` environment variable (the flag wins). Sessions with different names run in parallel, each with its own display, and do not interfere. Pass the same `--session` to every command (or export `SCRYPORT_SESSION`).
- Files live in `$XDG_RUNTIME_DIR/scryport/<name>/` (or `/tmp/scryport-<uid>/<name>/`): `app.stdout.log`, `app.stderr.log`, `shots/`, and so on. `launch` returns the directory as `session_dir`.
- When the application exits the session stays in the `exited` state so you can read `status` (exit code, signal) and `logs`. Input, `screenshot`, `resize`, `wait window` and `wait stable` then fail with `app_not_running`; `status`, `logs`, `windows`, `wait exit` and `stop` still work. Call `stop` to clean up.
- Always run `stop` when you are done: it terminates the application's process group (SIGTERM, then SIGKILL after 3 s), stops Xvfb and deletes the session directory, including screenshots saved without `--output`. `stop --all` stops every session.
- A session that receives no command for 30 minutes stops itself (`launch --idle-timeout SECONDS`; 0 disables).
- If a supervisor was killed, the next `scryport` command removes the stale session directory automatically; the application and Xvfb die with the supervisor.
- The application inherits your environment, with `DISPLAY`/`XAUTHORITY` pointed at the session and Wayland variables removed. It also receives `SCRYPORT_SESSION` and `SCRYPORT_SESSION_DIR`. Add more with `launch --env KEY=VALUE`.

## 10. Limitations

- Linux and X11 only. No Wayland, no GPU acceleration (software rendering), Vulkan is not supported.
- No window manager: no title bars, no window moving, no maximize. Use `resize`.
- `type` is ASCII only; no Unicode or IME input.
- One application per session. Run several sessions for several applications.
- Child processes that leave the application's process group (daemonizing grandchildren) are not terminated by `stop`.
- Continuously animating applications cannot be waited on with `wait stable`.
- No video recording, clipboard access or multi-monitor support.
