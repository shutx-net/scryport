# Using scryport through MCP

This guide is for people who connect an MCP client (an AI agent host such as Claude Code) to scryport, and for agents that find scryport's tools in their tool list. `scryport mcp` is a stdio [Model Context Protocol](https://modelcontextprotocol.io) server. It offers the commands of the `scryport` CLI as MCP tools, so an agent can launch a GUI application on a private virtual display, look at it, drive it, inspect it and stop it without a shell. What each command does is described in [agent-guide.md](./agent-guide.md); this guide covers only what MCP changes. The design is in [phase4.md](./phase4.md) (section 5).

The samples below come from real runs of `scryport mcp` against the `echo` fixture of this repository (`fixtures/echo`, program `scryport-echo`), sent with a small script. `...` marks a part left out. Process ids, display numbers, session paths, times, frame numbers and the length of base64 data differ from run to run, and the paths of files written in a temporary directory are shortened to `/tmp/shots`.

## 1. What the server is

- A thin layer over the CLI (the design rule P4-D3). One tool is one CLI command; a `tools/call` runs that command and returns the JSON it prints. The server adds no operation, argument or default that the CLI lacks. The only addition is that a successful `screenshot` also attaches the PNG as an image (section 6).
- One process per call. Each `tools/call` starts the same executable as a child (`scryport <command> ...`), reads its stdout, and ends it. The CLI's own parsing, checks, deadlines, error codes and cleanup are therefore the CLI's, and a crash of one call cannot take the server down.
- No state. The server keeps no session and no application: sessions are named, live in their own supervisor processes (as with the CLI), and every call says which one it means (section 5).
- stdio only. It reads one JSON-RPC message per line from stdin and writes one per line to stdout. It listens on no network port, and sends the client no requests or notifications. stderr is empty unless you pass `--verbose` (section 11).

## 2. Setup

### 2.1 A generic stdio configuration

Any client that starts stdio servers takes a command and arguments. The usual JSON form is:

```json
{"mcpServers":{"scryport":{"command":"scryport","args":["mcp"]}}}
```

`scryport` must be on the client's `PATH`, or give the full path to the binary as `command` (for example the `target/release/scryport` of your build, section 2 of [agent-guide.md](./agent-guide.md)).

### 2.2 Claude Code

```
claude mcp add scryport -- scryport mcp
```

`claude mcp add <name> -- <command> [args...]` registers a stdio server (`claude mcp add --help` lists the scope option `-s local|user|project` and `-e KEY=value` for the server's environment). The same entry as a project file `.mcp.json` is the JSON of section 2.1. `claude mcp get scryport` shows whether the client could connect.

A real client check: Claude Code 2.1.332 was connected to `scryport --verbose mcp` this way. It reported the server as connected, and the server's log showed that the client opened with `server/discover` and then `tools/list`, both for the revision 2026-07-28. That check made no tool call, and the older `initialize` handshake (section 3) was not used by that client; it is covered by the repository's tests only.

### 2.3 Xvfb must be on the server's PATH

The server starts the `scryport` CLI as its children, and the CLI starts `Xvfb`. The children inherit the server's environment, so `Xvfb` (with `xkbcomp` and the X keyboard data it needs) must be found on the `PATH` that the client gives the server. When it is not, `launch` fails with `dependency_missing`. Two ways:

- Start the client from `nix develop` in the repository, so that the dev shell's `PATH` is inherited.
- Give the server an environment of its own with a complete `PATH` that includes the directory of `Xvfb` and of `scryport`. With Claude Code: `claude mcp add scryport -e PATH=/path/to/xvfb/bin:/usr/bin:/bin -- /path/to/scryport mcp`. Other clients have their own settings for a server's environment; whether it adds to or replaces the inherited one is the client's decision, so give a complete value.

### 2.4 Working directory and the default session

- The server's working directory is the client's choice. Children inherit it, and relative paths in tool arguments (`output` of `screenshot`, `scenarios` of `test`, `cwd`, `command[0]` such as `./app`, ...) are resolved against it, exactly as for the CLI against the shell's directory. Use absolute paths when you are unsure where the server runs.
- A call without `session` uses the server's environment variable `SCRYPORT_SESSION`, or else `default`. Set it in the server's environment to give one client its own default session name. The server itself never reads it.

## 3. Protocol versions

The server implements the current revision, 2026-07-28, and also answers clients that start with the earlier `initialize` handshake.

| Revision | How a client talks to the server |
| --- | --- |
| 2026-07-28 | No handshake. Every request carries `params._meta` with `io.modelcontextprotocol/protocolVersion` and `io.modelcontextprotocol/clientCapabilities` (an object). `server/discover` tells the client what the server offers |
| 2025-11-25, 2025-06-18, 2025-03-26, 2024-11-05 | The client sends `initialize` first (and the notification `notifications/initialized`), then ordinary requests without those `_meta` fields |

How the server decides, per request:

- `_meta` with a protocol version that is one of the five above: the request is served as that version, whether or not `initialize` came before. A version that is not one of them is `-32022`.
- No version in `_meta` and an `initialize` was received earlier in the process: the request is served as the version `initialize` settled on (the last one if there were several). A client that sends the modern `_meta` after `initialize` is still served as modern.
- No version in `_meta` and no `initialize` yet: `-32602`. `ping` and `initialize` are accepted in every state.
- `initialize` answers the version the client asked for if it is one of the four earlier ones, otherwise 2025-11-25 (also when the client asked for 2026-07-28, which has no `initialize`).
- `_meta` must be an object, and `clientCapabilities` (an object) is required when the version is 2026-07-28. An earlier version needs no capabilities in `_meta`.
- Results of 2026-07-28 requests (also `ping` and tool results) carry `resultType` `"complete"` and `_meta` `io.modelcontextprotocol/serverInfo`; `server/discover` and `tools/list` also carry `ttlMs` 3600000 and `cacheScope` `"public"` (the tool list changes only with the binary). Results to earlier versions carry none of these. The tool definitions and the shape of `tools/call` results are the same for every version.

`server/discover` (2026-07-28):

```
-> {"jsonrpc":"2.0","id":1,"method":"server/discover","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}}}
<- {"jsonrpc":"2.0","id":1,"result":{"supportedVersions":["2026-07-28","2025-11-25","2025-06-18","2025-03-26","2024-11-05"],"capabilities":{"tools":{}},"instructions":"scryport runs Linux X11 GUI applications on a private Xvfb display and lets you drive and inspect them. Each tool runs the scryport CLI command of the same name ... Relative paths are resolved against the server's working directory.","resultType":"complete","ttlMs":3600000,"cacheScope":"public","_meta":{"io.modelcontextprotocol/serverInfo":{"name":"scryport","version":"0.1.0"}}}}
```

The `initialize` handshake (earlier versions):

```
-> {"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"demo","version":"1"}}}
<- {"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"scryport","version":"0.1.0"},"instructions":"scryport runs ... resolved against the server's working directory."}}
-> {"jsonrpc":"2.0","method":"notifications/initialized"}
-> {"jsonrpc":"2.0","id":2,"method":"tools/list"}
<- ... 26 tools, in the result key "tools" only
```

Methods the server answers: `server/discover`, `initialize`, `ping`, `tools/list` (always the same 26 tools in one page; a `cursor` other than `null` is `-32602`) and `tools/call`. It handles the notifications `notifications/initialized` (nothing to do) and `notifications/cancelled` (section 8) and ignores other notifications. It declares only the `tools` capability: no resources, prompts, logging, progress or subscriptions.

## 4. Tools

26 tools: one for every end command of the CLI (`wait` and `inspect` are split by kind: `wait_window`, `inspect_tree`, ...). A command added to the CLI without a tool fails a unit test. The list is the order of `scryport --help`. Every input schema has `additionalProperties: false`, a type and a one-line description for every property, and `required`. `readOnlyHint` is true for the tools marked R, which change neither a file nor the application's state (`inspect_state` and `inspect_tree` are not marked because `output` writes a file); `openWorldHint` is always false. The hints are only hints; whether to ask the user before a call is the client's decision.

Every tool has `timeout_ms` (integer, 0 or more; the CLI's `--timeout`, default as in the CLI: 10000 for `launch` and `wait_*`, 600000 for `test`, 5000 otherwise). Every tool except `sessions`, `compare` and `version` has `session` (string; the CLI's `--session`).

| Tool | CLI command | Arguments (`*` required) | R |
| --- | --- | --- | --- |
| `launch` | `launch` | `command`* (array of strings, at least one: the application and its arguments), `width`, `height` (integers, at least 1), `env` (array of `"KEY=VALUE"`), `cwd`, `no_wait`, `replace` (booleans), `idle_timeout` (seconds) | |
| `status` | `status` | | R |
| `sessions` | `sessions` | | R |
| `stop` | `stop` | `all` (boolean) | |
| `logs` | `logs` | `stream` (`"stdout"` or `"stderr"`), `tail` (integer) | R |
| `windows` | `windows` | | R |
| `resize` | `resize` | `width`*, `height`* (integers), `window` | |
| `screenshot` | `screenshot` | `output`, `window`, `image` (boolean, default true; MCP only, section 6) | |
| `move` | `move` | `x`*, `y`* (integers), `window` | |
| `click` | `click` | `x`*, `y`*, `button` (`"left"`, `"middle"`, `"right"`), `count`, `hold_ms`, `window` | |
| `drag` | `drag` | `x1`*, `y1`*, `x2`*, `y2`*, `button`, `duration_ms`, `window` | |
| `scroll` | `scroll` | `direction`* (`"up"`, `"down"`, `"left"`, `"right"`), `count`, `at` (`{"x":..,"y":..}`), `window` | |
| `key` | `key` | `combo`* (string), `hold_ms` | |
| `type` | `type` | `text`* (string) | |
| `wait_window` | `wait window` | `title` (regular expression) | R |
| `wait_stable` | `wait stable` | `quiet_ms`, `window`, `mask` (array of `{"x","y","width","height"}`) | R |
| `wait_exit` | `wait exit` | | R |
| `wait_adapter` | `wait adapter` | | R |
| `wait_frames` | `wait frames` | `count` (1 to 600) | R |
| `inspect_state` | `inspect state` | `pointer`, `output` | |
| `inspect_tree` | `inspect tree` | `root`, `type`, `label`, `output` (strings), `depth`, `limit` (integers, at least 1) | |
| `inspect_node` | `inspect node` | `id`* (string) | R |
| `inspect_metrics` | `inspect metrics` | | R |
| `compare` | `compare` | `expected`*, `actual`* (paths), `threshold`, `max_diff_pixels` (integers), `mask` (array of rectangles), `diff` (path) | |
| `test` | `test` | `scenarios`* (array of paths, at least one), `artifacts`, `baselines` (paths), `update_baselines` (boolean) | |
| `version` | `version` | | R |

Ranges and the allowed values of `button`, `stream` and `direction` are shown in the schema (`minimum`, `enum`) but checked by the CLI, which answers a bad value with its usual `usage` error (as a result with `isError: true`). `tools/list` returns the complete schemas; for example `click`:

Three points that the tool descriptions state because agents asked: `launch` returns when the first window is visible (with `no_wait` it returns when the process has started; neither waits for the Debug Adapter, so call `wait_adapter` before `inspect_*` or `wait_frames`); `x` and `y` of `move`, `click`, `drag` and `scroll` are screen coordinates, or window-relative with `window`, and the `screen_bounds` of `inspect_tree` are screen coordinates (its `bounds` are window-relative), so click the centre of `screen_bounds` without `window`; `wait_frames` does not count the frame that receives the request, so the wait is at least `count` frames.

```
{"name":"click","title":"Click","description":"Click at screen coordinates, or at coordinates relative to the window when window is given. To click a node found by inspect_tree, use the centre of its screen_bounds without window. Same as `scryport click X Y`.","inputSchema":{"type":"object","properties":{"x":{"type":"integer","description":"X coordinate in pixels"},"y":{"type":"integer","description":"Y coordinate in pixels"},"button":{"type":"string","enum":["left","middle","right"],"description":"Mouse button (default: left)"},"count":{"type":"integer","minimum":1,"description":"Number of clicks (default: 1)"},"hold_ms":{"type":"integer","minimum":0,"description":"Milliseconds the button stays pressed (default: 50)"},"window":{"type":"string","description":"Window ID, 0x-prefixed hex or decimal (see windows)"},"session":{"type":"string","description":"Session name (default: $SCRYPORT_SESSION or \"default\")"},"timeout_ms":{"type":"integer","minimum":0,"description":"Command timeout in milliseconds (default: 10000 for launch and wait_*, 600000 for test, 5000 otherwise)"}},"required":["x","y"],"additionalProperties":false},"annotations":{"readOnlyHint":false,"openWorldHint":false}}
```

## 5. From arguments to a command line

The server checks the JSON types of the arguments, then builds the CLI's argument list from them:

1. Check, without running anything. An argument that is not in the tool's schema (including `session` on `sessions`, `compare` and `version`), a missing required one, a value of the wrong type (`null` counts as wrong), a number that is not an integer without a fractional part that fits 64 bits (`2.0` and `1e3` are accepted, `1.5` and `2e19` are not), a string with a NUL character, and keys that are missing or extra in `at` and in the rectangles are answered with a `usage` result whose `details.argument` names the argument (section 6).
2. Build the argument list: `[--session=S] [--timeout=N] <command words> <options> [-- <positional arguments>]`.
   - A value option is one word `--flag=value`, so a value that starts with `-` is never taken for a flag. A boolean adds the bare `--flag` only when it is `true`. An array repeats the flag for every element. A point is `X,Y`, a rectangle `X,Y,W,H`.
   - Positional arguments (the command of `launch`, the coordinates of `click`, the text of `type`, the combination of `key`, the id of `inspect_node`, the paths of `compare` and `test`) always come after `--`. So negative coordinates and text such as `-5 -x` are passed as they are.
3. The CLI parses that list with its normal argument parser, so every flag's range and enum check is the CLI's.

Examples (the list is what `--verbose` prints for the call; `--verbose` itself is left out):

| Call | Command line |
| --- | --- |
| `click` with `{"session":"s1","x":-5,"y":10,"button":"right"}` | `scryport --session=s1 click --button=right -- -5 10` |
| `launch` with `{"command":["./app","--title","x"],"width":800,"height":600,"env":["A=1","B=2"],"no_wait":true}` | `scryport launch --width=800 --height=600 --env=A=1 --env=B=2 --no-wait -- ./app --title x` |
| `scroll` with `{"direction":"down","count":3,"at":{"x":400,"y":300}}` | `scryport scroll --count=3 --at=400,300 -- down` |
| `wait_stable` with `{"quiet_ms":200,"mask":[{"x":0,"y":0,"width":10,"height":10},{"x":5,"y":5,"width":2,"height":2}]}` | `scryport wait stable --quiet-ms=200 --mask=0,0,10,10 --mask=5,5,2,2` |
| `type` with `{"text":"-5 -x"}` | `scryport type -- "-5 -x"` |
| `compare` with `{"expected":"a.png","actual":"b.png","threshold":3}` | `scryport compare --threshold=3 -- a.png b.png` |
| `test` with `{"scenarios":["s.json"],"update_baselines":true,"timeout_ms":30000}` | `scryport --timeout=30000 test --update-baselines -- s.json` |

(The words are shown as one shell line for reading; the server passes the list to the child without a shell.)

## 6. Results

A `tools/call` result has `content`, `structuredContent` and `isError`:

| What the child printed | Result |
| --- | --- |
| One line holding a JSON object with a boolean `ok` | `content` is one text item with that line (without the newline) as the CLI printed it; `structuredContent` is the same JSON; `isError` is `true` exactly when `ok` is `false`. The exit code is not part of the result: the CLI's exit code follows from `error.code` (the table in [agent-guide.md](./agent-guide.md) section 8), so branch on `error.code` |
| Anything else (killed by a signal, no output, not JSON) | `isError: true` with the server's own `{"ok":false,"error":{"code":"internal","message":"scryport ended without a result","details":{"exit_code":<number or null>,"signal":<number or null>}}}` |
| A wrong argument (section 5) | `isError: true` with a `usage` error whose `details.argument` names it, in the CLI's usual shape |
| The child could not be started | `isError: true`, code `internal`, message `cannot start scryport: ...` |

So a failed command is a tool result with `isError: true`, not a JSON-RPC error (section 12), and the agent reads `error.code` and `error.hint` as with the CLI. A successful call:

```
-> {"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"version","_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}}}
<- {"jsonrpc":"2.0","id":3,"result":{"content":[{"type":"text","text":"{\"ok\":true,\"version\":\"0.1.0\",\"protocol\":1}"}],"structuredContent":{"ok":true,"version":"0.1.0","protocol":1},"isError":false,"resultType":"complete","_meta":{"io.modelcontextprotocol/serverInfo":{"name":"scryport","version":"0.1.0"}}}}
```

An error of the CLI (no such session) and an argument error:

```
-> {"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"status","arguments":{"session":"nope"},"_meta":{...}}}
<- {"jsonrpc":"2.0","id":4,"result":{"content":[{"type":"text","text":"{\"ok\":false,\"error\":{\"code\":\"session_not_found\",\"message\":\"no such session\",\"hint\":\"start one with: scryport launch -- <command>\"}}"}],"structuredContent":{"ok":false,"error":{"code":"session_not_found","message":"no such session","hint":"start one with: scryport launch -- <command>"}},"isError":true,"resultType":"complete","_meta":{...}}}
-> {"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"click","arguments":{"x":1},"_meta":{...}}}
<- {"jsonrpc":"2.0","id":6,"result":{"content":[{"type":"text","text":"{\"ok\":false,\"error\":{\"code\":\"usage\",\"message\":\"missing required argument 'y'\",\"details\":{\"argument\":\"y\"}}}"}],"structuredContent":{"ok":false,"error":{"code":"usage","message":"missing required argument 'y'","details":{"argument":"y"}}},"isError":true,"resultType":"complete","_meta":{...}}}
```

A child that is killed by a signal (here SIGKILL, sent by hand while `wait_window` was waiting) gives the internal result:

```
<- {"jsonrpc":"2.0","id":1,"result":{"content":[{"type":"text","text":"{\"ok\":false,\"error\":{\"code\":\"internal\",\"message\":\"scryport ended without a result\",\"details\":{\"exit_code\":null,\"signal\":9}}}"}],"structuredContent":{"ok":false,"error":{"code":"internal","message":"scryport ended without a result","details":{"exit_code":null,"signal":9}}},"isError":true,"resultType":"complete","_meta":{...}}}
```

**Screenshots.** After the text item of a successful `screenshot` the server adds `{"type":"image","data":"<base64>","mimeType":"image/png"}`: the bytes of the PNG that the CLI wrote to `path`. This saves the agent from reading the file. `structuredContent` and the text are unchanged and still name the file. Pass `"image": false` to get the text only (for example to save context when you only need the file). If the file is over 16 MiB or cannot be read, no image is attached and a second text item says `image not attached: <reason>`; `isError` stays false. Without `output` the PNG goes to the session's `shots/` directory, which `stop` deletes, so use `output` for a file you want to keep. A call (the base64 text is cut here; the real one is the whole PNG):

```
<- {"jsonrpc":"2.0","id":2,"result":{"content":[{"type":"text","text":"{\"ok\":true,\"session\":\"mcpdemo\",\"path\":\"/tmp/shots/shot.png\",\"width\":800,\"height\":600,\"origin\":{\"x\":0,\"y\":0},\"window\":null}"},{"type":"image","data":"iVBORw0KGgoAAAANSUhEUgAA...(the rest is cut: 4332 base64 characters in all)","mimeType":"image/png"}],"structuredContent":{"ok":true,...},"isError":false,"resultType":"complete","_meta":{...}}}
```

`inspect_state` and `inspect_tree` with `output` write the whole result to that file and return only a short summary, as the CLI does; use them for big results.

### 6.1 A session through MCP

The same loop as in [agent-guide.md](./agent-guide.md), as tool calls. The arguments of each call (the `_meta` is left out):

```
launch {"session":"mcpdemo","command":["scryport-echo","--title","demo"],"width":800,"height":600}
  -> {"ok":true,"session":"mcpdemo","display":":2","pid":3066415,"window":{"id":"0x400000","x":0,"y":0,"width":640,"height":480},"session_dir":"/run/user/1000/scryport/mcpdemo"}
screenshot {"session":"mcpdemo","output":"/tmp/shots/shot.png"}   (text and image)
click {"session":"mcpdemo","x":100,"y":100}
  -> {"ok":true,"session":"mcpdemo","position":{"x":100,"y":100},"button":"left","count":1}
key {"session":"mcpdemo","combo":"a"}
  -> {"ok":true,"session":"mcpdemo","key":"a"}
type {"session":"mcpdemo","text":"-5 -x"}
  -> {"ok":true,"session":"mcpdemo","typed":5}
wait_stable {"session":"mcpdemo"}
  -> {"ok":true,"session":"mcpdemo","elapsed_ms":324}
logs {"session":"mcpdemo","stream":"stdout","tail":4}
  -> {"ok":true,"session":"mcpdemo","stdout":{"path":"/run/user/1000/scryport/mcpdemo/app.stdout.log","lines":["{\"event\":\"key_press\",...","..."],"truncated":false}}
stop {"session":"mcpdemo"}
  -> {"ok":true,"session":"mcpdemo","stopped":true}
```

Always finish with `stop`. The server stops nothing by itself when it exits, and a session lives in its own supervisor (it ends by its idle timeout, 30 minutes by default; `launch` has `idle_timeout`).

## 7. Sessions, paths and concurrency

- The server holds no session. The session is the argument `session`, else `SCRYPORT_SESSION` in the server's environment, else `default`. Sessions of different names run in parallel and do not interfere. `sessions` lists them, whoever started them: sessions started by a shell on the same machine and user are visible to the MCP tools and the other way round.
- Paths. Relative paths resolve against the server's working directory (section 2.4), and the files the CLI writes (screenshots with `output`, `inspect --output`, `test` artifacts and baselines) are on the machine where the server runs.
- Calls run concurrently. There is no limit on their number, and a result is written when its call ends, in the order they end, not the order they were sent. While a call runs, the server still answers other requests (`ping`, `tools/list`, other calls). Two calls to the same session behave as two CLI commands run at once.
- Request ids. A `tools/call` whose id equals that of a call still running is answered with `-32600` (the running call is not affected). Ids are compared as JSON, so `1` and `"1"` are different. A cancelled call's id counts as running until its child process has ended (section 8), so a client must not reuse the id of a call it has cancelled at once.

## 8. Cancellation

A client cancels a call with the notification `notifications/cancelled` and the `requestId` of the call:

```
-> {"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":2}}
```

- The server sends SIGTERM to that call's `scryport` child, and SIGKILL if it has not ended after 20 seconds. The cancelled call is never answered, even if it ended by itself a moment before. A notification for a call that has ended, or an unknown id, is ignored.
- Most commands end at once, and nothing else needs doing. In the sample, a `wait_window` that waited 30 seconds was cancelled, a `ping` was answered immediately, and the cancelled call got no response at all.
- A cancelled `launch` is the exception: only the CLI process is stopped. The supervisor that was starting the session is detached and carries on, so the session may come up anyway. Look with `sessions` and, if there is one you do not want, `stop` it. The same is true when a `launch` is stopped in the shell.
- A cancelled `test` stops its own session first (SIGTERM makes `test` clean up as described in [visual-testing.md](./visual-testing.md) section 4.5) and then ends; no session or application is left. The clean-up fits into the 20 seconds unless the scenario was in the middle of a `launch` with a very long deadline (more than about 15 seconds), where it can be killed and leave the session; check with `sessions`.
- Cancelling a call of another kind never touches a session: `wait_*`, `click` and the rest only stop waiting or sending.

## 9. Shutdown

When the client closes the server's stdin (end of file), or a write to stdout fails (the client stopped reading), the server stops taking requests, sends SIGTERM to every running child (SIGKILL after 20 seconds), waits for all of them, and exits with code 0. The calls that were running are not answered. Children also get `PR_SET_PDEATHSIG` with SIGTERM, so they end when the server is killed. The server handles no signal itself: SIGTERM or SIGKILL ends it at once. Sessions that the tools started are not stopped by any of this: `stop` them, or let the idle timeout do it.

## 10. stdout, stderr and the global flags

The server writes nothing but JSON-RPC messages to stdout, and nothing child-made reaches it: a child's stdin is `/dev/null`, its stdout is a pipe the server reads, and its stderr goes to `/dev/null` (with `--verbose` to the server's stderr).

`--session` and `--timeout` are CLI flags and are refused by `mcp`; the session and the deadline are per call, as arguments. Even though `scryport mcp --help` lists them as global options, the server does not start:

```
$ scryport --session x mcp
{"ok":false,"error":{"code":"usage","message":"--session and --timeout cannot be used with mcp","hint":"pass `session` and `timeout_ms` as tool arguments"}}
[exit=2]
```

## 11. Diagnostics: `--verbose`

`scryport --verbose mcp` (or `scryport mcp --verbose`) writes one line per event to stderr, each starting with `scryport: `. Without the flag stderr stays empty. The children get `--verbose` as well and share the server's stderr, so their own lines are interleaved. A short run (a discover and a `version` call, then end of input):

```
scryport: mcp: request server/discover id=1 version=2026-07-28
scryport: mcp: request tools/call id=2 version=2026-07-28
scryport: mcp: run id=2 scryport ["--verbose", "version"]
scryport: mcp: ended id=2 status=exit status: 0 in 3 ms
scryport: mcp: stdin closed
scryport: mcp: all calls ended, exiting
```

The other lines: `mcp: notification <method>`, `mcp: initialize requested=<v> answered=<v>`, `mcp: cancelled id=<id> (SIGTERM)`, `mcp: killed id=<id> (SIGKILL)`, a ` (cancelled)` suffix on the `ended` line of a cancelled call, `mcp: cannot write to stdout: <error>`. The `request` line is written when the line arrives, before the version is checked, so rejected requests are logged too; `version=` is the version named in `_meta`, else the one `initialize` settled on, else `none`.

## 12. JSON-RPC errors

Only a request that is wrong in itself is a JSON-RPC error. A command that ran and failed is a result (section 6).

| Case | Code | Sample |
| --- | --- | --- |
| The line is not JSON | `-32700` (`id` null) | `Parse error: the line is not valid JSON` |
| Not a JSON-RPC request: not an object (a batch array too), `jsonrpc` is not `"2.0"`, no string `method`, `id` that is neither a string nor an integer; a line over 16 MiB (discarded up to its newline) | `-32600` (the request's `id` when it can be read, else null) | `id must be a string or an integer` |
| A `tools/call` with the id of a call still running | `-32600` | `a tools/call with this id is still running` |
| Unknown method | `-32601` | `Method not found: resources/list` |
| `_meta` missing its fields before `initialize`; `_meta` not an object; `initialize` without a version string; unknown tool; `params.name` not a string; `arguments` that is not an object (`null` too); a `cursor` other than `null` | `-32602` | `Unknown tool: nope`, `params.arguments must be an object` |
| `_meta` names a version the server does not support | `-32022`, `data.supported` (newest first) and `data.requested` | `Unsupported protocol version` |

The order matters: the version check runs before the method is looked up. So, while no `initialize` has come, any request without `_meta` (also one for a method the server does not have) is `-32602`, and a request whose `_meta` names an unsupported version is `-32022` even for an unknown method. `-32601` is returned only once the version is settled. Messages with a `result` or `error` and no `method` (a client's response; the server sends no requests) and unknown notifications are ignored; a notification never gets a reply. Samples:

```
-> {"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"nope","arguments":{},"_meta":{...}}}
<- {"jsonrpc":"2.0","id":8,"error":{"code":-32602,"message":"Unknown tool: nope"}}
-> {"jsonrpc":"2.0","id":9,"method":"resources/list","params":{"_meta":{...}}}
<- {"jsonrpc":"2.0","id":9,"error":{"code":-32601,"message":"Method not found: resources/list"}}
-> {"jsonrpc":"2.0","id":10,"method":"tools/list","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2020-01-01","io.modelcontextprotocol/clientCapabilities":{}}}}
<- {"jsonrpc":"2.0","id":10,"error":{"code":-32022,"message":"Unsupported protocol version","data":{"supported":["2026-07-28","2025-11-25","2025-06-18","2025-03-26","2024-11-05"],"requested":"2020-01-01"}}}
-> {"jsonrpc":"2.0","id":12,"method":"tools/list"}
<- {"jsonrpc":"2.0","id":12,"error":{"code":-32602,"message":"this request needs `_meta` with io.modelcontextprotocol/protocolVersion and io.modelcontextprotocol/clientCapabilities (protocol 2026-07-28), or an `initialize` request before it"}}
-> {"jsonrpc":"2.0","id":13,"method":"resources/list"}
<- {"jsonrpc":"2.0","id":13,"error":{"code":-32602,"message":"this request needs `_meta` ..."}}
-> {"jsonrpc":"2.0","id":14,"method":"ping"}
<- {"jsonrpc":"2.0","id":14,"result":{}}
-> {"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"version","arguments":{},"_meta":{...}}}      (id 7 is still running)
<- {"jsonrpc":"2.0","id":7,"error":{"code":-32600,"message":"a tools/call with this id is still running"}}
-> {"jsonrpc":"2.0","id":1,"method":"no/such/method","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2020-01-01","io.modelcontextprotocol/clientCapabilities":{}}}}
<- {"jsonrpc":"2.0","id":1,"error":{"code":-32022,"message":"Unsupported protocol version","data":{"supported":[...],"requested":"2020-01-01"}}}
```

## 13. Security

- The server runs with the rights of the user who started it, and a tool call can do what the CLI can: start any program, write files (screenshots, diff images, artifacts, baselines), run scenario files (which start programs), and stop sessions. Connect only clients you trust. The tool `annotations` are hints for the client's own confirmation prompts, nothing the server enforces.
- It listens on no network port. The only inputs are its stdin and the files and sockets of the CLI (the same user, the same permission checks).
- Screenshots (as images), `inspect` results and logs go to the model as tool results. If the application shows or reports secrets, they reach the model too. This is the same caution as for the CLI ([agent-guide.md](./agent-guide.md) section 10), with the difference that nobody reads the result before it is sent.
- Input is checked: lines over 16 MiB are refused, JSON types and NUL characters are checked before anything runs, and values go to the child as separate words without a shell.

## 14. Limitations

- Tools only: no resources, prompts, logging, progress notifications, subscriptions, tasks, completion or HTTP transport. A long `test` shows no progress; use `timeout_ms` and cancellation.
- The tools have no `outputSchema`; the result shapes are those of the CLI ([agent-guide.md](./agent-guide.md), section 4).
- One process per call costs a few milliseconds, which is small compared with an operation. The server runs as many children at once as the client asks for.
- Cancellation cannot undo what a command already did (a click that was sent stays sent), and a cancelled `launch` may leave a session (section 8).
- The server is Linux-only like the CLI.
- Real-client coverage is thin: only Claude Code 2.1.332 was used, over 2026-07-28, for the connect check of section 2.2 and for one agent trial that drove the C fixture with nine tool calls ([phase4.md](./phase4.md) section 11.2, P4-A12). The earlier handshake, cancellation and shutdown have not been used by a real client; they are exercised by the repository's integration tests with a client written for them (`tests/mcp.rs`).
