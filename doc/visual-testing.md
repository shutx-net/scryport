# Visual testing with scryport

This guide is for AI coding agents, CI authors and people who want to check that a GUI application still looks and behaves the same. It covers `scryport compare` (compare two images), `scryport test` (replay a scenario and check screens against baselines) and how to run both in CI. The basic commands (`launch`, `click`, `screenshot`, ...) are in [agent-guide.md](./agent-guide.md); the design decisions are in [phase3.md](./phase3.md).

All sample outputs below (`...` marks a part left out) come from real runs against the `echo` fixture of this repository (`fixtures/echo`, program `scryport-echo`). Absolute paths are shortened to `/work`, and timings differ from run to run.

## 1. Overview

- `compare EXPECTED ACTUAL` tells you whether two PNG files are the same, how many pixels differ and where. It needs no session.
- A **scenario** is a JSON file. It says how to launch the application, which commands to run, which values to expect from them and which screens must look like a stored image (a **baseline**).
- `test SCENARIO...` replays scenarios: each on its own private session, stopped at the end whatever happens. It prints one JSON result, writes `report.json`, and keeps the screens, diff images and logs of everything that did not pass.
- `test --update-baselines` creates or updates the baselines. Without it, `test` never writes a baseline.
- Exit codes: `0` everything passed, `6` a check did not hold (an image or an `expect` differs), `1` something could not be run, `2` a bad scenario or arguments, `4` the whole run timed out. A `test` that is interrupted by a signal prints its result and then ends by that signal, so the shell sees 128 plus the signal number instead. See section 4.

## 2. Comparing images

```
scryport compare EXPECTED ACTUAL [--threshold 0] [--max-diff-pixels 0] [--mask X,Y,W,H]... [--diff PATH]
```

`EXPECTED` is the reference (a baseline, or the screenshot taken before an action) and `ACTUAL` is the image to check. Both are converted to RGBA8 before comparing, so any PNG works. Images may have at most 2^26 pixels.

| Option | Meaning |
| --- | --- |
| `--threshold N` | A pixel differs when its largest channel difference (over R, G, B and A) is greater than N. 0 to 255, default 0 |
| `--max-diff-pixels N` | The images match when at most N pixels differ. Default 0 |
| `--mask X,Y,W,H` | A rectangle that is not compared, in image pixels from the top-left corner. X and Y are 0 or more, W and H are 1 or more. Repeatable. The part outside the image is ignored |
| `--diff PATH` | Write an image of the differences. The directory of PATH must exist, and PATH must not be `EXPECTED` or `ACTUAL` (the same file, also through a symlink, a hard link or `..`): that is a `usage` error and nothing is written. Written only when at least one pixel differs at all (also when the difference is tolerated); an existing file is left alone otherwise |

Example: a screenshot before and after `click 100 100` on the echo fixture.

```
$ scryport compare before.png before.png
{"ok":true,"expected":"/work/before.png","actual":"/work/before.png","width":800,"height":600,"diff_pixels":0,"max_delta":0,"bbox":null,"threshold":0,"max_diff_pixels":0,"diff":null}
[exit=0]
$ scryport compare before.png after.png --diff diff.png
{"ok":false,"error":{"code":"image_mismatch","message":"81 pixels differ (at most 0 allowed)","hint":"see where in the diff image: /work/diff.png","details":{"reason":"pixels","expected":"/work/before.png","actual":"/work/after.png","width":800,"height":600,"diff_pixels":81,"max_delta":225,"bbox":{"x":96,"y":96,"width":9,"height":9},"threshold":0,"max_diff_pixels":0,"diff":"/work/diff.png"}}}
[exit=6]
```

The marker of the echo fixture is 9x9 pixels (81 pixels) and `bbox` is its rectangle. Masking it, or allowing enough differing pixels, makes the same pair match:

```
$ scryport compare before.png after.png --mask 90,90,30,30
{"ok":true,...,"diff_pixels":0,"max_delta":0,"bbox":null,"threshold":0,"max_diff_pixels":0,"diff":null}
$ scryport compare before.png after.png --max-diff-pixels 100
{"ok":true,...,"diff_pixels":81,"max_delta":225,"bbox":{"x":96,"y":96,"width":9,"height":9},"threshold":0,"max_diff_pixels":100,"diff":null}
```

Result fields: `width`, `height`; `diff_pixels` (pixels over the threshold outside the masks); `max_delta` (the largest difference outside the masks); `bbox` (the smallest rectangle around the differing pixels, `null` when none); `threshold`, `max_diff_pixels` (the values used); `diff` (the diff image path, `null` if none was written).

**Sizes.** Images of different sizes never match. `details.reason` is `size` and there are `expected_size` and `actual_size`:

```
$ scryport compare before.png win.png
{"ok":false,"error":{"code":"image_mismatch","message":"image sizes differ: expected 800x600, actual 640x480","hint":"the images come from different screen or window sizes","details":{"reason":"size","expected":"/work/before.png","actual":"/work/win.png","expected_size":{"width":800,"height":600},"actual_size":{"width":640,"height":480},"diff":null}}}
```

(`win.png` was taken with `screenshot --window`.)

**Errors.** A missing file, a file that is not a PNG, or an image over the pixel limit is a `usage` error (exit 2) with `details.path` and `details.reason` (`not_found`, `unreadable`, `decode` or `too_large`). So is a `--diff` path whose directory does not exist (`reason` `no_such_directory`) and a `--diff` path that is one of the two inputs (`reason` `diff_is_input`; the diff image would overwrite it).

**Diff image.** It has the size of the expected image. Pixels over the threshold are red, pixels that differ but within the threshold are yellow, masked pixels are blue, and matching pixels are light grey (a brightened copy of the expected image).

**`wait stable --mask`.** Use the same rectangles to wait on a screen that is partly animated: `scryport wait stable --mask 0,0,640,480` ignores that rectangle. With `--window`, the rectangle is relative to the top-left corner of the captured part of the window: the `origin` that `screenshot --window` reports (the window's own corner, unless the window hangs over the edge of the screen). With the echo fixture started with `--animate` (it flips its window background every 50 ms):

```
$ scryport wait stable --timeout 1500
{"ok":false,"error":{"code":"timeout","message":"the screen did not stay unchanged for 300 ms within 1500 ms","hint":"the application may be animating continuously; use a fixed sleep instead","details":{"timeout_ms":1500,"quiet_ms":300}}}
[exit=4]
$ scryport wait stable --mask 0,0,640,480
{"ok":true,"session":"default","elapsed_ms":351}
```

## 3. Scenario format

A scenario is a UTF-8 JSON file. This is `tests/visual/echo-basic.json` of this repository:

```json
{
  "scenario": 1,
  "name": "echo-basic",
  "description": "The echo fixture: the initial screen, the screen after a click and after a key.",
  "launch": ["--width", "800", "--height", "600", "--", "scryport-echo", "--title", "scryport-visual"],
  "steps": [
    {"expect_screenshot": "echo-basic/initial.png"},
    {"run": ["click", "100", "100"]},
    {"expect_screenshot": "echo-basic/clicked.png"},
    {"run": ["windows"], "expect": {"/windows/0/width": 640, "/windows/0/height": 480}},
    {"run": ["key", "a"]},
    {"expect_screenshot": "echo-basic/key.png"},
    {"run": ["logs", "--stream", "stdout"], "expect": {"/stdout/truncated": false}}
  ]
}
```

### 3.1 Top-level fields

| Field | Required | Meaning |
| --- | --- | --- |
| `scenario` | yes | The format version. Only `1` is accepted |
| `name` | no | `[A-Za-z0-9][A-Za-z0-9_.-]{0,63}`. Defaults to the file name without its extension. It names the artifacts directory of the scenario, so it must be unique within one `test` run, and it cannot be `report.json` (a file of the artifacts directory; `usage`, pointer `/name`) |
| `description` | no | Text for people; not used |
| `launch` | yes | The arguments of `scryport launch`, including `--` and the application command. `--session`, `--replace` and `--verbose` are not allowed |
| `steps` | yes | An array of steps (may be empty) |

Unknown keys are errors, at every level, so a typo is never silently ignored. All problems are found before anything is started: `test` returns `usage` (exit 2) with `details.file` and `details.pointer` (a JSON Pointer to the problem, empty for a problem with the whole file):

```
$ scryport test tests/visual/echo-typo.json
{"ok":false,"error":{"code":"usage","message":"scenario /work/tests/visual/echo-typo.json: unknown field 'mak' (at /steps/5/mak)","details":{"file":"/work/tests/visual/echo-typo.json","pointer":"/steps/5/mak"}}}
[exit=2]
```

Always give `--width` and `--height` in `launch` so the screen size does not depend on a default. `test` adds `--env LC_ALL=C.UTF-8 --env TZ=UTC` in front of your `launch` arguments, so the locale and time zone are the same everywhere; an `--env` of your own for the same variable wins. The application command is resolved like in `launch`: a name without `/` is searched in `PATH`, a relative path is relative to `--cwd` of the `launch` arguments or else to the directory where `test` runs (not to the scenario file).

### 3.2 Steps

A step is an object with exactly one of `run`, `expect_screenshot` and `sleep_ms`, plus the keys that belong to it. It may also have a `note` string for people. Any other key, or a key that belongs to another kind of step, is an error.

| Key | Also allowed | What it does |
| --- | --- | --- |
| `run` | `expect` | Runs one scryport command given as an argument array, such as `["click", "100", "100"]`. Allowed: `status`, `logs`, `windows`, `resize`, `screenshot`, `move`, `click`, `drag`, `scroll`, `key`, `type`, `dispatch`, every `wait` and every `inspect`. `--timeout` sets the step's deadline. `--session` and `--verbose` are not allowed. A relative `--output` of `screenshot` or `inspect` (`state`, `tree` and `frame`) is written under the scenario's artifacts directory |
| `expect_screenshot` | `mask`, `threshold`, `max_diff_pixels`, `stable_ms`, `timeout_ms` | Checks the whole screen against the baseline file named by the value (section 3.3) |
| `sleep_ms` | | Sleeps 0 to 60000 ms. For applications that animate all the time and have no Debug Adapter |

The command in a `run` step is parsed exactly like on the command line, so anything that works there works here (and usage mistakes are found before the run starts). If the command returns an error, the step is an error (the scenario `error`s, section 4).

Three more mistakes are also found when the scenario is loaded, before anything is started, and are `usage` errors at the pointer `/steps/<i>/run` with the original message: `type` text with a character that is not printable ASCII, a `key` combination whose format, modifier or key name is not known, and `inspect state --pointer` with a value that is neither empty nor starting with `/`. (A key name that is valid but missing from the X server's keyboard layout is still found only when the step runs, as `unknown_key`.)

```
$ scryport test badtype.json
{"ok":false,"error":{"code":"usage","message":"scenario /work/badtype.json: unsupported character U+00E9 at index 3 (at /steps/0/run)","details":{"file":"/work/badtype.json","pointer":"/steps/0/run"}}}
[exit=2]
$ scryport test badkey.json
{"ok":false,"error":{"code":"usage","message":"scenario /work/badkey.json: unknown key name 'NoSuchKey' (at /steps/0/run)","details":{"file":"/work/badkey.json","pointer":"/steps/0/run"}}}
[exit=2]
$ scryport test badptr.json
{"ok":false,"error":{"code":"usage","message":"scenario /work/badptr.json: invalid --pointer 'camera/yaw': a JSON Pointer is empty or starts with '/' (at /steps/0/run)","details":{"file":"/work/badptr.json","pointer":"/steps/0/run"}}}
[exit=2]
```

(The steps were `["type", "café"]`, `["key", "ctrl+NoSuchKey"]` and `["inspect", "state", "--pointer", "camera/yaw"]`.)

`test` only launches the application; it does not wait for a Debug Adapter. For an application that embeds one, start `steps` with `{"run": ["wait", "adapter"]}`, before any `inspect` step (section 3.4).

The commands that use the adapter beyond `inspect state`, `tree`, `node` and `metrics` work as steps too, after the `wait adapter` step: `click --node ID` (and `move`, `scroll`) instead of computed coordinates, `dispatch EVENTS` to feed input events to the application without X, `wait log --match REGEX` and `inspect log` to wait for and read the application's own log, and `inspect frame --output frame.png` to save the application's own frame (the file lands in the scenario's artifacts directory). Two further mistakes are found at load time, as `usage` errors at `/steps/<i>/run`: the JSON of a `dispatch` step that is not valid events, and a `wait log --match` that is not a regular expression. A `wait log` step should name the entry it waits for (`--match`, and `--since` when an earlier entry could match too); if none comes before the step's deadline the step fails with `timeout`. These commands were run as steps against the C fixture started with `--ext` (`scryport launch -- scryport-c-fixture --ext`):

```json
{
  "scenario": 1,
  "name": "c-fixture-ext",
  "launch": ["--width", "800", "--height", "600", "--timeout", "30000", "--", "scryport-c-fixture", "--ext"],
  "steps": [
    {"run": ["wait", "adapter"]},
    {"run": ["click", "--node", "box-2"]},
    {"run": ["wait", "log", "--match", "selected box-2"]},
    {"run": ["inspect", "state", "--pointer", "/selected"], "expect": {"/state": "box-2"}},
    {"run": ["dispatch", "{\"type\":\"key_down\",\"key\":\"Escape\"}"]},
    {"run": ["wait", "log", "--since", "2", "--match", "selection cleared"]},
    {"run": ["inspect", "state", "--pointer", "/selected"], "expect": {"/state": null}},
    {"run": ["inspect", "frame", "--output", "frame.png"]}
  ]
}
```

```
$ scryport test c-fixture-ext.json --artifacts out
{"ok":true,"passed":1,"failed":0,"errors":0,"skipped":0,"updated":0,"elapsed_ms":327,"artifacts":"/work/out","report":"/work/out/report.json","scenarios":[{"name":"c-fixture-ext","file":"/work/c-fixture-ext.json","status":"passed","steps":8,...}]}
[exit=0]
$ ls out/c-fixture-ext
frame.png
```

With `{"run": ["dispatch", "{\"type\":\"jump\"}"]}` or `["wait", "log", "--match", "("]` as the step, nothing is started:

```
{"ok":false,"error":{"code":"usage","message":"scenario /work/bad-dispatch.json: invalid value '{\"type\":\"jump\"}' for '<EVENTS>': event 0: unknown type 'jump' (pointer_move, pointer_down, pointer_up, wheel, key_down, key_up, text) (at /steps/0/run)","details":{"file":"/work/bad-dispatch.json","pointer":"/steps/0/run"}}}
{"ok":false,"error":{"code":"usage","message":"scenario /work/bad-regex.json: invalid --match regex: regex parse error:\n    (\n    ^\nerror: unclosed group (at /steps/0/run)","details":{"file":"/work/bad-regex.json","pointer":"/steps/0/run"}}}
```

**`expect`** maps JSON Pointers (RFC 6901) to expected values. After the command succeeds, the JSON it would have printed (including `ok`) is looked up at each pointer. The step holds when every value equals the expected one. Equality is JSON equality: object key order does not matter, `1` equals `1.0`. A pointer that points at nothing is a mismatch. For example `{"/windows/0/width": 640}` or `{"/state": "cube-2"}`. A failing `expect` is `expect_mismatch`:

```
{"code":"expect_mismatch","message":"expect did not hold: \"/windows/0/width\" is 640 (expected 700)","hint":"print the command's output and compare it with the expect values","details":{"mismatches":[{"pointer":"/windows/0/width","expected":700,"actual":640}]}}
```

`details.mismatches` has `missing: true` and `actual: null` for a pointer that points at nothing.

### 3.3 `expect_screenshot`

```json
{"expect_screenshot": "echo-basic/key.png", "mask": [{"x": 0, "y": 0, "width": 10, "height": 10}], "stable_ms": 300, "timeout_ms": 5000}
```

| Key | Meaning | Default |
| --- | --- | --- |
| `expect_screenshot` | Path of the baseline PNG (non-empty string) | |
| `mask` | Array of `{x, y, width, height}` rectangles that are not compared and not considered when waiting for the screen to settle. `x`, `y` 0 or more, `width`, `height` 1 or more. Any other key in a rectangle is an error | none |
| `threshold` | 0 to 255, as in `compare` | 0 |
| `max_diff_pixels` | 0 or more, as in `compare` | 0 |
| `stable_ms` | How long the screen outside the masks must stay unchanged before it is captured. 1 or more | 300 |
| `timeout_ms` | Deadline of the step. Must be greater than `stable_ms` (the screen has to stay unchanged for `stable_ms` within `timeout_ms`; the defaults count), else the scenario is a `usage` error with the pointer of `timeout_ms` | 5000 |

Procedure:

1. Wait until the screen outside the masks has not changed for `stable_ms` (the same as `wait stable --mask`).
2. Capture the whole screen (the pointer is not moved and is never in screenshots) and compare it with the baseline using the step's mask, threshold and max_diff_pixels.
3. If it matches, the step passes. If not, go back to 1. The repetition covers an application that reacts to input a little late.
4. When `timeout_ms` is over: if at least one capture was compared, the step fails with `image_mismatch` for the last capture; if the screen never settled, the step is an error with `timeout` and a hint to mask the areas that keep changing. When it is the whole run's deadline that ran out instead, the step is always an error with `timeout` (the last mismatch is kept in `details.cut_short`, section 4.3).

A failing screen therefore takes the whole `timeout_ms` to report (about 5 s by default). In a scenario that is expected to fail (for example a check that a changed scenario is caught), lower `timeout_ms` (say 1500) on its `expect_screenshot` steps to get the report sooner.

With `--update-baselines` the procedure is shorter: wait for stability once, capture once, and write the capture as the baseline when the baseline is missing or does not match under the step's options. A baseline that already matches keeps its bytes. A baseline file is written at most once per run: when a later step of the same scenario, or of another scenario, names the same file, it is compared with what the earlier step settled and not written. If the screens differ, that step fails with `image_mismatch` and `details.reason` `baseline_conflict`; `details.set_by` is `{scenario, step}` of the step that settled the file, and the usual `actual`, `expected` and `diff` files are written. One file holds one screen: give such a step a baseline file of its own. A baseline that exists but is not a readable PNG is a `usage` error and is not overwritten. Missing directories are created.

**Path resolution.** A relative baseline path is resolved against `--baselines DIR` if you gave it, else against the directory of the scenario file. An absolute path is used as it is. Scenarios in the same directory share a baseline by naming the same relative path (both use `"base/selected.png"`), provided they show the same screen there (see `baseline_conflict` above). `--baselines` is needed only to share one when the scenarios are in different directories.

**Failures.** A screen that differs is an `image_mismatch` (the scenario is `failed`):

```
{"code":"image_mismatch","message":"162 pixels differ (at most 0 allowed)","hint":"see where in the diff image: /work/scryport-artifacts/echo-click2/2-clicked.diff.png","details":{"reason":"pixels","baseline":"/work/tests/visual/echo-click/clicked.png","actual":"/work/scryport-artifacts/echo-click2/2-clicked.actual.png","expected":"/work/scryport-artifacts/echo-click2/2-clicked.expected.png","diff":"/work/scryport-artifacts/echo-click2/2-clicked.diff.png","width":800,"height":600,"diff_pixels":162,"max_delta":225,"bbox":{"x":96,"y":96,"width":109,"height":109},"threshold":0,"max_diff_pixels":0}}
```

Here the scenario clicked at 200 200 instead of 100 100: two markers differ (81 + 81 pixels) and `bbox` spans both. A size difference has `reason` `size`, `expected_size` and `actual_size` instead of the counts. A missing baseline reads:

```
{"code":"image_mismatch","message":"the baseline /work/tests/visual/echo-click/initial.png does not exist","hint":"create it with: scryport test /work/tests/visual/echo-click.json --update-baselines","details":{"reason":"baseline_missing","baseline":"/work/tests/visual/echo-click/initial.png","actual":"/work/scryport-artifacts/echo-click/0-initial.actual.png"}}
```

A screen that never settles is an error, not a mismatch:

```
{"code":"timeout","message":"the screen did not stay unchanged for 300 ms within 1500 ms","hint":"the screen never settled; mask the areas that keep changing (\"mask\" in the step)","details":{"timeout_ms":1500,"quiet_ms":300}}
```

### 3.4 Example: an application with a Debug Adapter

The raylib fixture (`tests/visual/raylib-select.json`) is a static 3D scene with five labelled cubes. The scenario selects the cube `gamma` and checks the screen. The click point comes from the application, so first run one exploratory session with the same fixed size as the scenario:

```
scryport launch --width 800 --height 600 -- scryport-raylib-odin
scryport wait adapter
scryport inspect tree
scryport stop
```

`inspect tree` without `--label` lists every node, so one session gives the coordinates of all the cubes. For `gamma` it returns (abridged):

```
{"id":"cube-2","label":"gamma","screen_bounds":{"x":491,"y":231,"width":108,"height":112},...}
```

Click the centre of `screen_bounds`, with integer division: `x + width/2` = 491 + 54 = 545 and `y + height/2` = 231 + 56 = 287. On a static scene and with the same `--width` and `--height`, these coordinates stay valid in every run, so you do not need to look them up again.

The scenario (the committed file also checks the initial screen):

```json
{
  "scenario": 1,
  "name": "raylib-select",
  "launch": ["--width", "800", "--height", "600", "--timeout", "30000", "--", "scryport-raylib-odin"],
  "steps": [
    {"run": ["wait", "adapter"]},
    {"run": ["click", "545", "287"]},
    {"run": ["wait", "frames"]},
    {"run": ["inspect", "state", "--pointer", "/selected"], "expect": {"/state": "cube-2"}},
    {"expect_screenshot": "raylib-select/selected.png"}
  ]
}
```

`wait adapter` comes first because `test` does not wait for the adapter. `wait frames` lets the application present the click, and the `inspect state` expect verifies from data that `gamma` (`cube-2`) is the selected cube, so the baseline can be trusted without viewing it. To test another cube, read its `screen_bounds` from the same `inspect tree` output, change the click and the expected value, and keep the baseline path to compare against the same baseline.

## 4. Running scenarios

```
scryport test SCENARIO... [--baselines DIR] [--artifacts DIR] [--update-baselines] [--timeout MS]
```

`SCENARIO` is a file or a directory (its `*.json` files run in name order). Scenarios run one after the other. To run in parallel, start several `test` commands with different `--session` and `--artifacts`.

| Option | Meaning |
| --- | --- |
| `--baselines DIR` | Where relative baseline paths are resolved (default: the directory of each scenario file). Use one directory per environment (section 6) |
| `--artifacts DIR` | Where results are written. Default `scryport-artifacts` in the current directory |
| `--update-baselines` | Write the missing or non-matching baselines |
| `--timeout MS` | Deadline of the whole run, default 600000. It may be exceeded by up to 5 s, which stopping a session can take |
| `--session NAME` | The session name to use for every scenario. By default each scenario gets `test-<pid>-<n>` |

Per scenario, `test` launches the application, runs the steps in order, stops at the first step that fails, copies the session logs to the artifacts when the scenario did not pass, and stops the session. It never touches a session it did not start: if the session name is taken by a running session, that scenario is an error (`session_exists`); that session is not stopped and its logs are not copied. A panic inside a scenario ends only that scenario (an `error` with `internal`); its session is stopped and the next scenario runs.

All steps pass:

```
$ scryport test tests/visual/echo-click.json
{"ok":true,"passed":1,"failed":0,"errors":0,"skipped":0,"updated":0,"elapsed_ms":1827,"artifacts":"/work/scryport-artifacts","report":"/work/scryport-artifacts/report.json","scenarios":[{"name":"echo-click","file":"/work/tests/visual/echo-click.json","status":"passed","steps":6,"elapsed_ms":1826,"updated":[],"artifacts":"/work/scryport-artifacts/echo-click","failure":null}]}
[exit=0]
```

When a scenario does not pass, the same object is `error.details` of a failure. This is the result of the changed scenario of section 3.3 (the `error` inside `failure` is shortened to `...`; it is the object shown in section 3.3):

```
$ scryport test tests/visual/echo-click2.json --baselines tests/visual
{"ok":false,"error":{"code":"test_failed","message":"1 of 1 scenarios failed","hint":"details are in /work/scryport-artifacts/report.json and in the directories under /work/scryport-artifacts","details":{"passed":0,"failed":1,"errors":0,"skipped":0,"updated":0,"elapsed_ms":5940,"artifacts":"/work/scryport-artifacts","report":"/work/scryport-artifacts/report.json","scenarios":[{"name":"echo-click2","file":"/work/tests/visual/echo-click2.json","status":"failed","steps":3,"elapsed_ms":5938,"updated":[],"artifacts":"/work/scryport-artifacts/echo-click2","failure":{"step":2,"action":"expect_screenshot","error":{"code":"image_mismatch", ...}}}]}}}
[exit=6]
```

### 4.1 Result fields

Top level: `passed`, `failed`, `errors`, `skipped` (counts of scenarios), `updated` (number of baselines written), `elapsed_ms`, `artifacts` (absolute path), `report` (path of `report.json`, which has the same content without `ok`) and `scenarios`.

Per scenario: `name`, `file`, `status`, `steps` (steps started, including the failing one; 0 for a skipped scenario or a failed launch), `elapsed_ms`, `updated` (absolute paths of the baselines written), `artifacts` (the directory of this scenario), `failure`.

`failure` is `null` or `{"step": N, "action": ..., "error": {code, message, hint?, details?}}`. `step` is the 0-based index in `steps`; it is `null` when the launch or the stop failed, and then `action` is `launch` or `stop`. For steps, `action` is `run`, `expect_screenshot` or `sleep_ms`.

| `status` | Meaning |
| --- | --- |
| `passed` | Every step passed |
| `failed` | An `expect` or `expect_screenshot` did not hold (`expect_mismatch`, `image_mismatch`) |
| `error` | The launch, a step or the stop returned an error (`timeout`, `app_exited`, `app_start_failed`, `session_exists`, `interrupted`, ...). An application that crashes ends here |
| `skipped` | The whole run's deadline was over before it started, or the run was interrupted before it started (section 4.5) |

### 4.2 Exit codes

`test` decides in this order: a bad scenario (`usage`, exit 2, nothing is run) -> the run was interrupted by a signal (`interrupted`, section 4.5) -> the run's deadline was reached (`timeout`, exit 4) -> some scenario is `error` (`test_error`, exit 1) -> some scenario is `failed` (`test_failed`, exit 6) -> success (0). `interrupted` is listed with exit code 1, but it is the one result after which `test` does not exit by itself: it prints the result and then ends by the signal it received, so the status the shell sees is 128 plus the signal number (130 for SIGINT, 143 for SIGTERM, 129 for SIGHUP). Branch on `error.code` when you have the JSON. So 6 always means "the application is running but looks or behaves differently from the expectation", and 1 means "the check could not be carried out; look at the environment, the tool or the application first".

```
$ scryport test tests/visual/broken.json --artifacts out-broken
{"ok":false,"error":{"code":"test_error","message":"1 of 1 scenarios could not be run to the end","hint":"details are in /work/out-broken/report.json and in the directories under /work/out-broken","details":{"passed":0,"failed":0,"errors":1,"skipped":0,"updated":0,"elapsed_ms":1,"artifacts":"/work/out-broken","report":"/work/out-broken/report.json","scenarios":[{"name":"broken","file":"/work/tests/visual/broken.json","status":"error","steps":0,"elapsed_ms":0,"updated":[],"artifacts":"/work/out-broken/broken","failure":{"step":null,"action":"launch","error":{"code":"app_start_failed","message":"cannot start 'no-such-app': command not found"}}}]}}}
[exit=1]
```

### 4.3 Deadlines

The `--timeout` of `test` covers the whole run. Each step's deadline is the shorter of its own (the command's default or its `--timeout` for `run`, `timeout_ms` for `expect_screenshot`) and what is left of the whole run. When the whole run's deadline passes, the running scenario ends with `timeout`, the remaining scenarios are `skipped`, and `test` returns `timeout` (exit 4) whose `details` are the same result object. A scenario that did not pass when the deadline was used up is always an `error` with `timeout`, never `failed`: a screen compared in a retry window that the deadline cut short is not trustworthy. What it found is kept in `failure.error.details.cut_short`. Raise `--timeout` to see the real result.

### 4.4 Artifacts

```
<DIR>/.scryport-artifacts              marker file
<DIR>/report.json                      the result
<DIR>/<name>/<i>-<stem>.actual.png     the capture that did not match (i = step index, stem = baseline file name without extension)
<DIR>/<name>/<i>-<stem>.expected.png   a copy of the baseline
<DIR>/<name>/<i>-<stem>.diff.png       diff image (same size, some pixel differs)
<DIR>/<name>/*.log                     session logs (app.stdout.log, app.stderr.log, supervisor.log, xvfb.log, ...) of a scenario that did not pass
```

A run that passes leaves no `.actual.png`. A missing baseline leaves only `.actual.png`.

`test` creates the directory and puts the marker file in it. At the start of every run it deletes the contents of a directory that has the marker, and uses an empty directory (placing the marker). A non-empty directory without the marker is refused with `usage` and nothing is deleted. It also refuses, with nothing deleted, when `--baselines`, the location of any baseline, or (for a marked directory) a scenario file is inside the artifacts directory, because the next run would delete them:

```
$ scryport test tests/visual/echo-click2.json --baselines tests/visual --artifacts tests
{"ok":false,"error":{"code":"usage","message":"the baseline location /work/tests/visual is inside the artifacts directory /work/tests, which every run clears","hint":"keep the baselines outside --artifacts; nothing was deleted","details":{"path":"/work/tests"}}}
```

The application itself is checked the same way, for every scenario: its working directory (the `--cwd` of the `launch` arguments, resolved against the directory where `test` runs, or that directory itself when there is no `--cwd`) and its program path, when the program name contains a `/` (resolved against that working directory), must not be inside the artifacts directory. A bare name such as `scryport-echo` is searched in `PATH` and not checked. The check does not depend on the marker file. Nothing is deleted or created when it fails:

```
$ scryport test incwd.json --artifacts out
{"ok":false,"error":{"code":"usage","message":"the working directory /work/out/app of the application of scenario 'incwd' is inside the artifacts directory /work/out, which every run clears","hint":"move the artifacts directory or the application; nothing was deleted","details":{"path":"/work/out"}}}
[exit=2]
$ scryport test inprog.json --artifacts out
{"ok":false,"error":{"code":"usage","message":"the program /work/././out/app/prog of the application of scenario 'inprog' is inside the artifacts directory /work/out, which every run clears","hint":"move the artifacts directory or the application; nothing was deleted","details":{"path":"/work/out"}}}
[exit=2]
```

(The scenarios launched with `--cwd out/app` and with `./out/app/prog`.)

So keep the artifacts directory separate (for example `scryport-artifacts` or `target/scryport-artifacts`).

### 4.5 Interrupted runs

`test` handles SIGINT (Ctrl-C), SIGTERM (a CI timeout, a cancelled MCP call) and SIGHUP (a closed terminal) for the whole run. On the first of them it cleans up after itself:

1. It copies the session logs of the running scenario to that scenario's artifacts directory and stops the session (the stop has 5 seconds). It does not wait for the running step: that step ends because its session is gone. If the scenario's `launch` is still running, the launch finishes first and the session is stopped right after it (a `launch` that fails cleans up on its own), so the clean-up takes at most the `launch` deadline plus 5 seconds.
2. A scenario that was running and had not passed is an `error`. Its `failure.error` has the code `interrupted`, the message `interrupted by <signal name>` and `details.signal` (`SIGINT`, `SIGTERM` or `SIGHUP`). If a step was cut short, the step's own error is kept in `details.cut_short` (here `display_lost`, because the session was stopped under the step); `failure.step` and `failure.action` are those of the step. A scenario that already passed keeps its status, and the scenarios that had not started are `skipped`.
3. It writes `report.json` and prints one JSON line. The top-level error has the code `interrupted`, the message `interrupted by <signal name> (<n> of <total> scenarios were not run)`, and `details` is the result object of section 4.1.
4. It ends by the signal it received (the default action of that signal, raised again after the output was flushed). A shell loop that runs `test` therefore stops on Ctrl-C, and the status is 128 plus the signal number.

```
$ scryport test hang.json two.json --artifacts art
{"ok":false,"error":{"code":"interrupted","message":"interrupted by SIGTERM (1 of 2 scenarios were not run)","hint":"details are in /work/art/report.json and in the directories under /work/art","details":{"passed":0,"failed":0,"errors":1,"skipped":1,"updated":0,"elapsed_ms":700,"artifacts":"/work/art","report":"/work/art/report.json","scenarios":[{"name":"hang","file":"/work/hang.json","status":"error","steps":1,"elapsed_ms":696,"updated":[],"artifacts":"/work/art/hang","failure":{"step":0,"action":"run","error":{"code":"interrupted","message":"interrupted by SIGTERM","hint":"the session of the scenario was stopped; run the scenarios again","details":{"signal":"SIGTERM","cut_short":{"code":"display_lost","message":"the virtual display died; the session was cleaned up","hint":"start a new session with: scryport launch -- <command>"}}}}},{"name":"two","file":"/work/two.json","status":"skipped","steps":0,"elapsed_ms":0,"updated":[],"artifacts":"/work/art/two","failure":null}]}}}
[ended by SIGTERM about 0.1 s after the signal; no scryport process or session was left]
```

(Here `hang.json` launched the echo fixture and waited for a window title that never appears, and SIGTERM was sent to `test` while it waited. `scryport sessions` afterwards listed no session, and `art` held `report.json`, the marker file and `hang/` with the session logs.)

Things to know:

- A signal that was ignored when `test` started (a `test` started with `nohup` ignores SIGHUP, for example) stays ignored.
- A second signal of any of the three, while the clean-up is still running, ends `test` at once by that signal's default action. The session may then still be running.
- A signal that arrives after the last scenario has finished still gives the `interrupted` result.
- Only `test` handles signals. Other commands still end at once when they are killed, and a `launch` that is stopped half way can leave the session it was starting.

What is left to clean up by hand is the case where `test` could not clean up: a second signal, SIGKILL (`kill -9`, an out-of-memory kill, a CI runner that kills the process group), or a crash. Then the application, Xvfb and the supervisor of the scenario that was running keep going until the session's idle timeout (30 minutes by default) stops them. The sessions of `test` are named `test-<pid>-<n>` (`<pid>` is the process id of that `test`, `<n>` the number of the scenario, starting at 1), or the name you gave with `--session`. Find and stop them:

```
$ scryport sessions
$ scryport stop --session test-12345-2
$ scryport stop --all
```

`sessions` lists every session with its state; the ones whose name begins with `test-` are from `test`. `stop --all` also stops sessions that are not from `test`, so use it only when nothing else is running. A `test` that was killed without a clean-up also leaves the artifacts directory as it was: the next run clears it.

## 5. Baselines

A baseline is the PNG of a screen that you accept as correct. Commit baselines next to the scenarios.

1. Write the scenario with `expect_screenshot` steps for the screens you care about.
2. Create the baselines on the environment that you will compare in (section 6):

   ```
   $ scryport test tests/visual/echo-click.json --update-baselines
   {"ok":true,"passed":1,"failed":0,"errors":0,"skipped":0,"updated":3,"elapsed_ms":1649,"artifacts":"/work/scryport-artifacts","report":"/work/scryport-artifacts/report.json","scenarios":[{"name":"echo-click","file":"/work/tests/visual/echo-click.json","status":"passed","steps":6,"elapsed_ms":1647,"updated":["/work/tests/visual/echo-click/initial.png","/work/tests/visual/echo-click/clicked.png","/work/tests/visual/echo-click/key.png"],"artifacts":"/work/scryport-artifacts/echo-click","failure":null}]}
   ```

3. **Check every baseline that was written** (`updated` lists them). With an image viewer, look at it: a baseline of a broken screen makes the broken screen the expectation. Without one, put a structured check next to each `expect_screenshot`, such as an `inspect state` step with `expect` (section 3.4), so that the state the baseline shows is verified from data. Check for sensitive content too (see section 8).
4. Run `scryport test` without `--update-baselines`. It should pass, again and again.
5. Commit the scenario and the baselines.
6. When a change of the application is intended, `test` fails with `image_mismatch`. Read `bbox` and the diff image to make sure the difference is the intended one, run `test --update-baselines` (it rewrites only the baselines that do not match, and reports them in `updated`), review the changed PNGs and commit them. Several baselines can change from one change: after a click, the marker of the echo fixture also stays on the later screens.

Without `--update-baselines`, a missing baseline fails the step and nothing is written.

## 6. Reproducibility

An image check is only as stable as the screen. What to do:

- **Fix the screen size.** Put `--width` and `--height` in the scenario's `launch`.
- **Locale and time zone** are fixed by `test` (`LC_ALL=C.UTF-8`, `TZ=UTC`). Interactive `launch` still inherits your environment. Override with `--env` in the scenario's `launch` if the application needs something else.
- **Time, randomness and animation** belong to the application. Give the application a switch that makes it deterministic (a random seed, a fixed clock, animation off) and pass it in `launch`. Areas that keep changing despite that (a clock, a spinner) go into `mask`; masks also apply to the wait for a quiet screen.
- **Fonts and libraries** come from the environment. Create baselines in the same environment that checks them (the same Nix flake lock, the same container image). If you need baselines for several environments, keep one directory per environment and select it with `--baselines`.
- **The pointer** never appears in screenshots, so you need not move it away.
- **Wait for the application**: `expect_screenshot` already waits for a quiet screen and retries until `timeout_ms`, so you do not need `sleep_ms` after an input. An application that never has a quiet screen needs masks.

What was measured with the fixtures of this repository (`echo`, which draws with plain X11 only, and `raylib-odin`, a 3D scene drawn by Mesa's llvmpipe software renderer with the font built into raylib):

- Static screens (initial, after a click, after a key, 800x600 and 1280x800) were pixel-identical across repeated captures in one session, across sessions, and across parallel sessions on different display numbers.
- They were also pixel-identical in six environments: local Nix and a local container, three GitHub Actions runners (AMD EPYC 7763 with AVX2, EPYC 9V45 and EPYC 9V74 with AVX-512) and a container on one of the runners. So exact comparison (`threshold` 0, `max_diff_pixels` 0) is the default, and the committed baselines of this repository are compared exactly.
- An animated raylib scene (`--animate`) differs between two captures in tens of thousands of pixels (32,000 to 58,000, over a 800x452 area), so there is nothing useful to mask: stop the animation in the application, or check state with the Debug Adapter instead. The echo fixture's `--animate` changes only its own window, so masking the window makes a wait succeed.
- llvmpipe's output can depend on the CPU feature level: setting `GALLIUM_OVERRIDE_CPU_CAPS=sse4.1` changed the raylib image (the same in every measured environment, but different from the default). If your baselines differ between machines, for example on a CPU without AVX2, add `--env GALLIUM_OVERRIDE_CPU_CAPS=sse4.1` to the `launch` of the scenario, create the baselines with it, and the images were the same in every environment measured. `LP_NUM_THREADS=1` and `LP_NATIVE_VECTOR_WIDTH=128` did not change the image. `test` does not set any Mesa variable by itself.
- Baselines of this repository were made on x86_64 and are checked only there.

Not measured: applications that draw text with system fonts. Expect differences between machines with different fonts, and pin the environment.

## 7. CI recipe

This job uses the Nix flake of this repository (the dev shell provides `scryport`'s build tools, Xvfb and Mesa). It builds the binary, runs the scenarios, and keeps the artifacts when something fails:

```yaml
name: visual
on: [push, pull_request]

jobs:
  visual:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v7
      - uses: cachix/install-nix-action@v32
      - name: Build scryport
        run: nix develop -c cargo build --release
      - name: Run the visual scenarios
        run: |
          nix develop -c sh -c 'PATH="$PWD/target/release:$PATH" scryport test tests/visual --artifacts target/scryport-artifacts'
      - name: Keep the artifacts of a failure
        if: failure()
        uses: actions/upload-artifact@v7
        with:
          name: scryport-artifacts
          path: target/scryport-artifacts
          if-no-files-found: ignore
```

Notes:

- `scryport test` exits with 6 when a screen differs and with 1 when it could not run. The step fails in both cases; the JSON on stdout says which. To treat them differently, branch on the exit code in the shell.
- The application that the scenario launches must be on `PATH` (as `scryport-echo` is for the repository's own tests) or given by a path in `launch`.
- The artifacts contain the screens, so a failing job shows exactly what the application drew; download the artifact, open `<name>/<i>-<stem>.diff.png` and the `.actual.png`.
- Create the baselines in the same kind of environment as the job (section 6). Do not generate them on a laptop and compare them on a runner with a different CPU or different fonts unless you have checked that they match.
- Do not run `--update-baselines` in CI to make a job pass: that accepts any screen. Update baselines locally, review and commit them.
- In a repository that runs several jobs, give each job its own `--artifacts` and artifact `name`.

## 8. Limitations and security

- Linux and X11 only; software rendering. No recording, no perceptual comparison and no anti-aliasing tolerance: pixels are compared exactly, unless you set `threshold` and `max_diff_pixels`.
- No variables, conditions, loops or parallel execution inside a scenario; the format is deliberately small.
- A scenario starts the application and runs its commands, like a script. Run only scenarios you trust.
- Screenshots, baselines, copied logs and `report.json` contain what the application draws and prints. Before you commit a baseline or publish the artifacts of a CI run, check that no password, token, personal data or customer data is visible. A baseline in a public repository is public.
- `test` deletes only the contents of an artifacts directory that carries its marker file, and writes only there and, with `--update-baselines`, to the baseline files. It refuses to start when a baseline or a scenario would be deleted by that.
- PNG files are read with a size limit (2^26 pixels), so a huge image cannot use all of the memory.
