# scryport Debug Protocol

> Protocol version: **1**

The Debug Protocol lets scryport ask a running application questions about itself: its application state, its scene (the things it draws, with their positions on screen), its rendering progress, and, optionally, the frame it drew, the log it kept and the input it should handle. The application embeds a small component, the **adapter**. The scryport supervisor is the **client** of the protocol. This document is the specification for people who write adapters. It is also the reference for agents that read what `scryport inspect` returns.

Words in capitals (MUST, SHOULD, MAY) have their usual RFC 2119 meaning.

## 1. Overview

- The adapter runs inside the application and calls one function, `poll`, once per frame from the application's main loop. The adapter has no threads. Reading requests, handling them and writing the answers all happen inside `poll`.
- The supervisor listens on a Unix domain socket and the adapter connects to it. Requests flow in the opposite direction: the supervisor sends JSON-RPC requests and the adapter answers.
- Adapters are optional, and they are inert unless the application was started by scryport.
- Version 1 contains six read-only methods and three optional ones: `Renderer.captureFrame` (the application's own rendering, written as raw pixels to a file), `Input.dispatchEvent` (input events handed to the application's own input handling) and `Log.subscribe` (the application's log, sent as `Log.entryAdded` notifications). There are no application-specific methods.
- `Input.dispatchEvent` is the only method that changes the application's state. It does so through the application's own input handling, as the same input from a user would: the protocol never writes state directly, and the application decides what an event does (and can refuse it).
- The protocol version stays **1**. The three methods and the notification are compatible extensions: an adapter announces the ones it implements in `methods` (section 4), the supervisor never sends one that is not listed, and an adapter that predates them keeps working. Raising the number would make a supervisor refuse every adapter that reports the old one (section 4).

```
scryport CLI --(ctl.sock)--> supervisor --(debug.sock, JSON-RPC)--> adapter (in the app)
```

## 2. Transport and framing

- **Socket.** A Unix domain stream socket (`AF_UNIX`, `SOCK_STREAM`). The supervisor passes its path to the application in the environment variable `SCRYPORT_DEBUG_SOCKET`. If the variable is unset or empty the adapter MUST do nothing, and it MUST NOT create a socket.
- **Connection.** The adapter connects once, at initialisation. It does not retry after a failed connect and it does not reconnect after a disconnect (section 9). The supervisor accepts one adapter connection at a time.
- **Framing.** One message is one line: a single JSON value encoded as UTF-8, terminated by a line feed (`\n`). A message MUST NOT contain a raw line feed (JSON escapes `\n` inside strings, and compact encoders emit no other line feeds). A carriage return before the line feed is not allowed. Empty lines are ignored.
- **Size cap.** A message is at most **16 MiB (16777216 bytes)**, not counting the terminating line feed. A longer line is a protocol violation (section 8). An adapter therefore never sends a response over the cap; it answers with an error instead (section 9, rule 8). For scale: a scene node with typical `props` encodes to about 206 bytes, so 10000 nodes are about 2.06 MB. Adapters should apply `Scene.getTree` limits while walking the scene, never by encoding everything and truncating afterwards.
- **Encoding.** All messages are JSON-RPC 2.0 objects with `"jsonrpc":"2.0"`. Batches (JSON arrays) are not used, and an adapter does not need to support them.

## 3. Using JSON-RPC

- **Direction.** Requests go from the supervisor to the adapter only. The `id` of a request is a positive integer chosen by the supervisor, and the adapter echoes it back unchanged in the response.
- **Responses.** The adapter sends responses, and the notification of section 3 below. A response has exactly one of `result` and `error`. A response with neither, or with both, is invalid (section 8).
- **Notifications from the adapter** (messages without an `id`). Version 1 defines one, `Log.entryAdded` (section 6.9). An adapter sends it only after it has answered `Log.subscribe`. Any other notification is reserved for later versions: the supervisor ignores it, and this is not a violation. Adapters SHOULD NOT send other notifications in version 1. A message with a `method` and an `id` is not a notification and is invalid as a response (section 8), but a malformed `Log.entryAdded` (without an `id`) is only dropped (section 6.9).
- **Pipelining.** The supervisor may send the next request before the previous one is answered. The adapter MAY answer in any order. In particular a `Renderer.waitFrames` response normally arrives after the responses to requests sent later. The adapter matches responses to requests by `id` only.
- **Abandoned requests.** If the CLI's deadline passes, the supervisor stops waiting for the request but does not cancel it. The adapter is not told. When a response for an abandoned request arrives later, the supervisor drops it silently. This is not a violation and the connection stays open. The adapter needs no special handling for this.
- **Unknown fields.** Receivers MUST ignore fields they do not know. This applies to the adapter (params, extra members of the request object) and to the supervisor (results).
- **Requests the adapter cannot parse.** For a line that is not valid JSON the adapter SHOULD answer with error `-32700` and `id: null`. For valid JSON that is not a request object, answer `-32600`. Messages without an `id` are notifications and receive no response.

## 4. Handshake, versioning and capabilities

When the connection is established the supervisor sends `Application.getInfo` as the first request:

```json
{"jsonrpc":"2.0","id":1,"method":"Application.getInfo","params":{"protocol":1,"session":"default"}}
```

`params.protocol` is the highest protocol version the supervisor speaks. `params.session` is the scryport session name. The adapter answers in its next `poll`:

```json
{"jsonrpc":"2.0","id":1,"result":{"protocol":1,"adapter":{"name":"scryport-odin","version":"0.1.0"},"app":{"name":"my-app","version":"1.2.3"},"methods":["Application.getInfo","Runtime.getState","Scene.getTree","Scene.getNode","Renderer.getMetrics","Renderer.waitFrames"]}}
```

| Field | Meaning |
| --- | --- |
| `protocol` | The protocol version the adapter implements, an integer. Version 1 is described here. |
| `adapter.name`, `adapter.version` | Name and version of the adapter implementation. |
| `app.name`, `app.version` | Name and version of the application. |
| `methods` | The methods the adapter implements. |

- **The handshake has no deadline.** It is answered inside `poll`, so an application that takes a while to reach its first frame stays in the `waiting` state until then.
- **Versioning.** `protocol` is bumped only for incompatible changes. Compatible extensions (new optional fields, new optional methods) keep the number. If the adapter reports a `protocol` the supervisor does not support, the supervisor closes the connection and reports the adapter as `closed` with reason `version_mismatch`.
- **Capability negotiation.** `Application.getInfo` is mandatory. All other methods are optional and the adapter lists exactly the ones it implements in `methods`. The supervisor never sends a method that is not listed. If it is called anyway (or any unknown method), the adapter answers `-32601`.
- **Order of `methods`.** An adapter lists its methods in this order, leaving out the ones it does not implement: `Application.getInfo`, `Runtime.getState`, `Scene.getTree`, `Scene.getNode`, `Renderer.getMetrics`, `Renderer.waitFrames`, `Renderer.captureFrame`, `Input.dispatchEvent`, `Log.subscribe`. (The supervisor does not depend on the order; `scryport status` shows the list as it was reported.)
- **Compatibility in both directions.** An adapter that predates `Renderer.captureFrame`, `Input.dispatchEvent` and `Log.subscribe` does not list them, so `scryport inspect frame`, `dispatch`, `inspect log` and `wait log` answer `method_not_supported` for it, and everything else works. A supervisor that predates them never sends `Log.subscribe` or the other methods, so a new adapter stays quiet: it sends no `Log.entryAdded` before it has answered `Log.subscribe`, and it answers nothing it was not asked.
- **Subscription.** After a handshake whose `methods` lists `Log.subscribe`, the supervisor sends `Log.subscribe` before it reports the adapter as connected (section 6.9).

## 5. The frame counter and `poll`

Every `Runtime.*`, `Scene.*`, `Renderer.*` and `Input.*` result, and the `Log.subscribe` result, carries `frame`, the **frame counter**: the number of times the adapter's `poll` has been called, counted from 1 for the first call. The adapter increments the counter at the start of `poll`, so a request read during a `poll` reports that poll's frame number. (One exception: the `frame` of a `Log.entryAdded` notification is the counter when the application logged the entry, and it is 0 for an entry logged before the first `poll`.)

Because the adapter works only inside `poll`, state and scene are always read at a frame boundary and are consistent with each other. The application needs no locking.

Applications SHOULD call `poll` exactly once per frame, right after the frame has been presented (for example after `EndDrawing` in raylib). Then the state an adapter reports reflects the frame the user is looking at. Calling `poll` twice per frame or skipping frames makes `frame` count polls, not displayed frames.

## 6. Methods

All results are JSON objects. `params` may be omitted when a method takes none.

### 6.1 `Application.getInfo`

Described in section 4. The result has no `frame`.

### 6.2 `Runtime.getState`

Returns the application-specific state.

- Params: none.
- Result: `{"frame": N, "state": {...}}`. `state` is a JSON object whose content the application defines.

### 6.3 `Scene.getTree`

Returns scene nodes as a flat array in pre-order (a node precedes its descendants, and siblings keep their order).

| Param | Meaning |
| --- | --- |
| `root` | Id of the node to start from. When omitted, the whole scene is returned. |
| `depth` | Maximum distance from the starting point, a positive integer. When omitted, there is no limit. |
| `type` | Return only nodes whose `type` equals this string exactly. |
| `label` | Return only nodes whose `label` contains this string (case-sensitive substring). A node without a `label` never matches. |
| `limit` | Maximum number of nodes to return, a positive integer. |

Result: `{"frame": N, "nodes": [...], "truncated": false}`.

Semantics:

- **Origin and depth.** With `root`, the origin is that node. The node itself is included at depth 0 (the filters apply to it like to any other node), its children are at depth 1 and so on. With `root` omitted, the origin is a virtual top node that is not returned: the top-level nodes are at depth 1. A node is considered when its depth is at most `depth`.
- **Filters do not prune.** `type` and `label` only decide which considered nodes are returned. A node that fails the filters is skipped, but its descendants are still examined.
- **`parent` is the original parent.** Each returned node reports the id of its real parent (or `null`), even when that parent is not in the result. Ancestors are never added to the result because a descendant matched.
- **`child_count`.** When `depth` cuts a node's children off (the node is at the depth limit and has children), the node carries `child_count`, the number of its direct children. The field is omitted otherwise.
- **`limit` and `truncated`.** At most `limit` nodes are returned, counted after filtering. `truncated` is `true` if at least one further node would have matched but was not returned, and `false` otherwise. The adapter stops walking as soon as it knows.
- **Unknown `root`.** Error `-32001`.
- **Invalid params** (wrong types, `depth` or `limit` below 1): error `-32602`.

Node fields:

| Field | Required | Meaning |
| --- | --- | --- |
| `id` | yes | A string that is unique in the scene and stays the same across frames for as long as the object exists. |
| `type` | yes | The node kind, a string. |
| `parent` | yes | The parent's `id`, or `null` for a top-level node. |
| `label` | no | A human-readable name. |
| `visible` | no | Whether the node was drawn in this frame. |
| `bounds` | no | The bounding rectangle drawn in this frame, `{"x","y","width","height"}` in pixels, origin at the top-left corner of the application window. Omitted for nodes without a position or outside the screen. |
| `child_count` | no | See above. |
| `props` | no | Application-defined attributes (a JSON object). |

The adapter reports window-relative `bounds`. The supervisor adds the window position and reports `screen_bounds` to the CLI user.

Example result:

```json
{"frame":1234,"nodes":[{"id":"node-1","type":"graph_node","parent":null,"label":"main.go","visible":true,"bounds":{"x":312,"y":188,"width":40,"height":40},"props":{"selected":false}}],"truncated":false}
```

### 6.4 `Scene.getNode`

- Params: `{"id": "<node id>"}` (required string, else `-32602`).
- Result: `{"frame": N, "node": {...}}` with the node fields above.
- An unknown id returns error `-32001`.

### 6.5 `Renderer.getMetrics`

```json
{"frame":1234,"fps":59.8,"frame_time_ms":{"last":16.7,"avg":16.7,"max":21.3},"extra":{"draw_calls":42}}
```

`fps` and `frame_time_ms` are computed by the adapter from the intervals between consecutive `poll` calls, over the most recent 60 intervals (about one second at 60 FPS). `last` is the latest interval, `avg` and `max` cover the window and `fps` is `1000 / avg`. Before two polls have happened there is no interval, and the adapter reports zeros. All numbers MUST be finite. `extra` is an object of application-defined metrics, and may be empty.

### 6.6 `Renderer.waitFrames`

- Params: `{"count": N}`, an integer from 1 to 600. Anything else is `-32602`.
- Result: `{"frame": M}` where `M = k + N` and `k` is the frame counter of the `poll` that read the request.

**Timing rule.** `count` counts the polls after the one that read the request. The reading poll is not counted. A request read during the poll whose frame is `k` is answered during the poll whose frame is `k + count`, and never earlier. For example, a `{"count": 3}` request read in frame 10 stays pending through frames 10, 11 and 12 and is answered in frame 13 with `{"frame": 13}`.

This is the rule the scryport default of `wait frames` (3) was measured against: after a click returns, an application that polls right after presenting each frame reflected the input in its state and on screen within 2 polls in all 120 trials of the measurement. Counting 3 polls after the request therefore leaves margin.

### 6.7 `Renderer.captureFrame` (optional)

Returns the frame the application drew, as raw pixels. The application hands its own pixels to the adapter (a render target, a software framebuffer, a read-back of its window), so the result is the application's rendering, not what the X server shows.

The pixels do not travel in a message. A raw RGBA8 frame is `width × height × 4` bytes and base64 grows it by a third, so the 16 MiB cap of section 2 would limit the frame to about 3.1 megapixels:

| Screen | RGBA8 | base64 | Fits in 16 MiB |
| --- | --- | --- | --- |
| 1280×800 | 4,096,000 | 5,461,336 | yes |
| 1920×1080 | 8,294,400 | 11,059,200 | yes |
| 2560×1440 | 14,745,600 | 19,660,800 | no |
| 3840×2160 | 33,177,600 | 44,236,800 | no |

Instead the supervisor names a file, and the adapter writes the raw pixels into it. Both run as the same user on the same machine (that is what a Unix domain socket means), and the file is in the session directory, which is usually a RAM-backed file system.

- Params: `{"path": "<absolute path>"}`, a string. The supervisor chooses a file that does not exist yet, in the directory `frames/` of the session directory (mode 0700), for example `/run/user/1000/scryport/default/frames/1.rgba`.
- Result: `{"frame": N, "width": W, "height": H, "format": "rgba8"}`. `format` is `rgba8` in version 1.

```json
{"jsonrpc":"2.0","id":3,"method":"Renderer.captureFrame","params":{"path":"/run/user/1000/scryport/default/frames/1.rgba"}}
{"jsonrpc":"2.0","id":3,"result":{"frame":3,"width":640,"height":480,"format":"rgba8"}}
```

What the adapter does:

- It asks the application for its pixels, inside `poll`, and creates the file with `O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC` and mode 0600. It MUST NOT write to an existing file or follow a symbolic link (the creation fails then), and it MUST NOT remove a file it did not create.
- The content is the rows from the top row down, `width × 4` bytes per row in the order R, G, B, A, with no padding between rows, `width × height × 4` bytes in all. The adapter writes the whole file and closes it before it answers. Writing happens during `poll`: 1.2 MB at 640×480 and 8.3 MB at 1920×1080, a few milliseconds in a RAM-backed file system.
- `width` and `height` are at least 1, and `width × height` is at most 2^26 (67,108,864 pixels, 256 MiB as RGBA8). This is the limit scryport also applies when it reads PNG files.
- On any failure the adapter removes the file it has written so far and answers an error. Applications may hand the pixels over with a row stride that is different from `width × 4` (the C and Odin adapters accept this), but the file is always packed as above.

Errors:

| Code | Message | Cause |
| --- | --- | --- |
| `-32000` | `the application failed to produce a frame` | the application's callback failed, or it did not hand over pixels |
| `-32000` | `the frame is too large` | more than 2^26 pixels |
| `-32000` | `the frame size is invalid` | a width or height below 1, or a row stride that cannot hold a row |
| `-32000` | `the frame could not be written: <reason>` | the file could not be created or written (an existing file or symbolic link gives `File exists`) |
| `-32602` | `'path' must be a string` | `path` is missing or not a string |
| `-32602` | `'path' must not contain a NUL byte` | a C string cannot carry it |

What the supervisor checks before it trusts the answer: `width` and `height` are integers from 1 up (at most 2^32 − 1), `width × height` is at most 2^26, `format` is `rgba8`, `frame` is a non-negative integer, and `path` is a regular file (not a symbolic link) of exactly `width × height × 4` bytes. It reads the file without following symbolic links, refuses a file that changes size while it is read, converts the pixels to a PNG and removes the raw file whatever the outcome. A frame that fails a check is reported to the user as an `adapter_error` with `details.reason` `invalid_frame`; it is not a protocol violation and the connection stays open.

A request that the supervisor abandoned (its deadline passed, section 3) can still be answered later, and the adapter then still writes the file. The supervisor removes such a leftover at the start of its next capture, and the whole directory goes with the session.

### 6.8 `Input.dispatchEvent` (optional)

Hands input events to the application's own input handling, without X: the pointer and the keyboard focus do not move, and nothing reaches other windows. The application treats an event like the user's input and its state changes as a result. It is the only method in version 1 that changes the application; what changes is decided by the application.

```json
{"jsonrpc":"2.0","id":4,"method":"Input.dispatchEvent","params":{"events":[{"type":"pointer_down","x":250,"y":240,"button":"left"},{"type":"pointer_up","x":250,"y":240,"button":"left"}]}}
{"jsonrpc":"2.0","id":4,"result":{"frame":8,"events":2}}
```

| `type` | Fields |
| --- | --- |
| `pointer_move` | `x`, `y` |
| `pointer_down`, `pointer_up` | `x`, `y`, `button` (`left`, `middle` or `right`) |
| `wheel` | `x`, `y`, `dx`, `dy` (wheel steps; positive `dy` is down, positive `dx` is right) |
| `key_down`, `key_up` | `key`, an X keysym name such as `a`, `Return`, `Escape`, `Left`, `F5` or `Control_L` |
| `text` | `text`, a UTF-8 string |

- Params: `{"events": [...]}`, an array of 1 to 64 event objects. Coordinates are integers in pixels, with the origin at the top-left corner of the application window (the same as `bounds`, section 6.3). They may lie outside the window. They are integers in the range −2147483648 to 2147483647; a number written with a fraction or an exponent is not an integer here.
- The adapter checks the shape of every event (a string `type` of the seven above, the fields of that type with the JSON types above, the integer range, the button names, a non-empty `key`) before it delivers the first, and delivers nothing if any event is wrong (`-32602`). It ignores unknown fields and fields the type does not use, and does not pass them on. `key` and `text` MUST NOT contain a NUL byte (`-32602`). Limits that only make sense to a user, such as the range of wheel steps, the table of key names and the length of `text`, are checked by the `scryport dispatch` command before it sends anything, so an adapter may accept any value of the right type.
- The adapter delivers the events in order, inside `poll`, one at a time, to the application. The application answers for each event whether it handled it. If it did not, the adapter stops, does not deliver the rest, and answers `-32000` with the message `the application did not handle event <i> (<type>)` (the index `i` counts from 0) and `"data": {"index": i}`. The events before it have been delivered and stay delivered.
- Result: `{"frame": N, "events": K}`; `K` is the number of events delivered, all of them for a success, and `frame` is the poll in which they were delivered. Most applications show the effect in the next frame, so a client waits (`Renderer.waitFrames`) before it looks.
- Success means that the application accepted the events. It does not mean that anything useful happened, and it says nothing about how the same input would behave through X.
- Like every request, `Input.dispatchEvent` cannot be cancelled (section 3). A request that timed out for the user may still be read later, and the events are then still delivered.

Errors:

| Code | Message | Cause |
| --- | --- | --- |
| `-32602` | `'events' must be an array of 1 to 64 events` | `events` is missing, not an array, empty, or has more than 64 elements |
| `-32602` | `event <i>: ...` | the event is wrong, for example `event 0: 'button' must be left, middle or right`, `event 1: unknown type 'jump'`, `event 2: 'key' must be a non-empty string`, `event 3: 'x' must be an integer from -2147483648 to 2147483647`, `event 4: 'text' must not contain a NUL byte` |
| `-32000` | `the application did not handle event <i> (<type>)` | the application refused the event; `data` is `{"index": i}` |

### 6.9 `Log.subscribe` and `Log.entryAdded` (optional)

The application passes log entries to its adapter, and the adapter sends them to the supervisor as notifications. The supervisor keeps them, so a command can read them later, also after the application has exited. This is separate from the application's own standard output and standard error, which the supervisor already captures.

```json
{"jsonrpc":"2.0","id":2,"method":"Log.subscribe","params":{}}
{"jsonrpc":"2.0","id":2,"result":{"frame":2}}
{"jsonrpc":"2.0","method":"Log.entryAdded","params":{"frame":0,"level":"info","message":"started"}}
{"jsonrpc":"2.0","method":"Log.entryAdded","params":{"frame":120,"level":"warn","message":"selected box-1","dropped":12}}
```

The adapter:

- Takes entries from the application one at a time: a level (`debug`, `info`, `warn` or `error`) and a UTF-8 message. It does nothing with them when it is not connected (the application was not started by scryport, the connection failed or ended), so an application that runs on its own collects nothing.
- Keeps the entries in a queue of at most 1,000 until they are sent. It starts to queue before `Log.subscribe` arrives, so an entry logged at start-up is not lost. When the queue is full the entry is dropped and counted.
- Answers `Log.subscribe` (params: an empty object) with `{"frame": N}`, and answers again the same way if it is asked again: there is one subscription. It sends `Log.entryAdded` only after it has answered `Log.subscribe`, and never before the answer.
- Sends the queued entries in `poll`, oldest first, after it has answered the requests it read in that poll, so the answer to `Log.subscribe` always comes first and an entry logged inside a callback goes out in the same `poll`. It sends at most 256 entries per `poll`. Before it writes each entry it looks at how much it has written and not yet got through (the unsent data), and if that is 1 MiB or more it stops for this `poll`. An entry can be much larger on the wire than its message (every control character becomes `\u00XX`, six bytes), so this check is made for each entry, not once per `poll`; with it a flood of entries cannot reach the 64 MiB of unsent data at which the C and Odin adapters give up the connection.
- Sends `params` with `frame`, `level`, `message` and, when entries were dropped, `dropped`. `dropped` is a positive integer, the number of entries dropped from the full queue since the last one that carried `dropped`; it goes on the first entry queued after the drop (so also on an entry that is sent before the subscription). If nothing is logged after a drop, the count is sent with the next entry that is. `frame` is the frame counter when the application logged the entry, 0 before the first `poll` (section 5).
- Cuts a message of more than 65,536 bytes: it goes back to the start of a UTF-8 character (up to three bytes), keeps at most 65,536 bytes and appends U+2026. Invalid UTF-8 becomes U+FFFD when the line is written, after the cut, so a message on the wire can be longer than 65,536 bytes, and its escaped JSON up to about six times longer. The supervisor accepts any length that fits the 16 MiB line cap.

The supervisor:

- Sends `Log.subscribe` once per connection, straight after a successful handshake whose `methods` lists it and before it reports the adapter as `connected`. It never sends it to an adapter that does not list it.
- Accepts `Log.entryAdded` only on a connection where it sent `Log.subscribe` and the subscription did not fail. Entries on any other connection are dropped silently. An entry whose `params` is not an object, whose `frame` is not an integer of 0 or more, whose `level` is not one of the four, whose `message` is not a string, or whose `dropped` is not an integer of 1 or more is dropped and a line in `adapter.log` says why; it is not a protocol violation, because closing the adapter would end every other command too.
- Numbers the entries from 1 within the session (`seq`) and stamps each with the time it arrived. It keeps at most 10,000 entries and 8 MiB of message text, and drops the oldest when either limit is passed (so numbers can be missing at the start). The buffer lives until the session ends, also after the adapter disconnects or the application exits, and the numbers go on across a reconnection.
- Does not write `Log.entryAdded` lines to `adapter.log` (a chatty application would fill its 16 MiB and push the requests out); everything else it exchanges with the adapter is still logged.
- Treats an error answer to `Log.subscribe` as a failed subscription for that connection: it records the error, accepts no entries, and `scryport inspect log` and `wait log` report an `adapter_error`.

## 7. Errors

Errors use the JSON-RPC shape `{"code": <int>, "message": "<text>", "data": <optional>}`.

| Code | Meaning |
| --- | --- |
| `-32700` | The line is not valid JSON. |
| `-32600` | The message is not a valid request object. |
| `-32601` | The method does not exist or is not implemented by this adapter. |
| `-32602` | Invalid params. The messages of the optional methods are in sections 6.7 and 6.8. |
| `-32603` | Internal error in the adapter. |
| `-32000` | The application failed to produce the state, scene or frame (a callback failed), refused an input event (section 6.8), or the result would not fit the message cap (section 9, rule 8). |
| `-32001` | The requested node does not exist. |

An error may carry `data`. The only use in version 1 is `Input.dispatchEvent`, whose `-32000` error for an event the application did not handle has `"data": {"index": i}`, the index of that event in `events` (section 6.8). The supervisor passes the whole error object on to the user, so `data` reaches the CLI's `details`.

The `-32000` messages of `Renderer.captureFrame` are in section 6.7: `the application failed to produce a frame`, `the frame is too large`, `the frame size is invalid` and `the frame could not be written: <reason>`.

## 8. Protocol violations

The supervisor closes the connection and reports the adapter as `closed` with reason `protocol_error` when it receives:

- a line that is not valid JSON, or that is longer than the 16 MiB cap;
- a message that is not a valid JSON-RPC response (no `result` and no `error`, or both, or no usable `id`);
- a response for an `id` it never issued (a response for an abandoned request is not a violation, see section 3).

All requests still waiting are failed. The cause is logged in the session's `supervisor.log` and the raw exchange in `adapter.log`.

A connection that simply ends (end of file or a socket error) is not a violation. The adapter is reported as `closed` with reason `disconnected`.

## 9. Adapter requirements

An adapter, in any language, MUST:

1. Do nothing when `SCRYPORT_DEBUG_SOCKET` is unset or empty.
2. Make the socket close-on-exec, so child processes of the application do not inherit it.
3. Use non-blocking sends and receives, so `poll` never blocks the frame. What cannot be written now (`EAGAIN`) stays buffered and is sent by the next `poll`.
4. Send with `MSG_NOSIGNAL` (or otherwise suppress `SIGPIPE`), so a disconnected supervisor cannot terminate the application.
5. Connect once at initialisation, and never retry or reconnect. After a failed connect, a disconnect (end of file or error) or a protocol failure on its side, close the socket and become inert: `poll` then does nothing.
6. Not disturb the application's memory. For example, do not release or reset the application's temporary allocator, and use a dedicated allocator.
7. Ignore unknown fields and answer unknown methods with `-32601`.
8. Never send a response line longer than 16777216 bytes, counting the terminating line feed. When the serialized response to a request would exceed that, answer the same `id` with error `-32000` and a message such as "result exceeds the 16 MiB message limit" instead. The supervisor closes the connection with `protocol_error` on an over-long line, and the adapter never reconnects, so one huge result (for example `Scene.getTree` with a very large `limit`) would otherwise end the adapter for the rest of the session. (The cap on a received line does not count the line feed; the rule for sending is one byte stricter on purpose.)

An adapter that implements the optional methods of section 6 MUST also:

9. Create the `Renderer.captureFrame` file without ever writing to an existing file or following a symbolic link (`O_CREAT | O_EXCL | O_NOFOLLOW`, mode 0600, close-on-exec), and remove a partly written file when the request fails.
10. Keep to the limits of section 6.9: a queue of at most 1,000 entries, at most 256 entries per `poll`, no entry written while 1 MiB or more of earlier output is unsent (checked before each entry), messages of at most 65,536 bytes, and no loss of the connection because of the log. Send `Log.entryAdded` only after it has answered `Log.subscribe`.
11. Check the shape of the events of `Input.dispatchEvent` before it delivers any, and never report an event the application did not handle as a success (answer `-32000` with `data.index`, section 6.8).

Adapters SHOULD apply `Scene.getTree` filters and `limit` during the scene walk, so that a request costs time and memory in proportion to what it returns.

Application data returned through the protocol is visible to whoever can run `scryport inspect` for the session. Applications are responsible for not exposing secrets through `state`, `props`, the pixels of a captured frame or the log. A client that has `Input.dispatchEvent` available can change the application as a user could (through X, `scryport click` and `scryport key` can already do the same), so an application that is shipped to users should not enable `capture`, `dispatch` or `log`, or the adapter at all.

## 10. Example

`->` is supervisor to adapter and `<-` is adapter to supervisor. The numbers on the left are the frame counters of the polls in which each line is written or read. The adapter implements all nine methods. The lines were put together from real exchanges (the `adapter.log` of the echo fixture, which implements these methods, and the exact lines the C adapter's unit tests check) and numbered as one session. A `Log.entryAdded` is written at the end of a `poll`, after the answers of that poll. The first entry has `"frame":0` because the application logged it before its first `poll`, and it waits for the subscription; the second was logged by the callback that handled the events, so it goes out in that same `poll`.

```
 1  -> {"jsonrpc":"2.0","id":1,"method":"Application.getInfo","params":{"protocol":1,"session":"default"}}
 1  <- {"jsonrpc":"2.0","id":1,"result":{"protocol":1,"adapter":{"name":"scryport-odin","version":"0.1.0"},"app":{"name":"demo","version":"0.1.0"},"methods":["Application.getInfo","Runtime.getState","Scene.getTree","Scene.getNode","Renderer.getMetrics","Renderer.waitFrames","Renderer.captureFrame","Input.dispatchEvent","Log.subscribe"]}}
 2  -> {"jsonrpc":"2.0","id":2,"method":"Log.subscribe","params":{}}
 2  <- {"jsonrpc":"2.0","id":2,"result":{"frame":2}}
 2  <- {"jsonrpc":"2.0","method":"Log.entryAdded","params":{"frame":0,"level":"info","message":"demo started"}}
 7  -> {"jsonrpc":"2.0","id":3,"method":"Scene.getTree","params":{"label":"main","limit":10}}
 7  <- {"jsonrpc":"2.0","id":3,"result":{"frame":7,"nodes":[{"id":"node-1","type":"graph_node","parent":null,"label":"main.go","visible":true,"bounds":{"x":312,"y":188,"width":40,"height":40}}],"truncated":false}}
 9  -> {"jsonrpc":"2.0","id":4,"method":"Renderer.waitFrames","params":{"count":2}}
 9  -> {"jsonrpc":"2.0","id":5,"method":"Runtime.getState"}
 9  <- {"jsonrpc":"2.0","id":5,"result":{"frame":9,"state":{"selected":null}}}
11  <- {"jsonrpc":"2.0","id":4,"result":{"frame":11}}
12  -> {"jsonrpc":"2.0","id":6,"method":"Scene.getNode","params":{"id":"nope"}}
12  <- {"jsonrpc":"2.0","id":6,"error":{"code":-32001,"message":"node not found"}}
14  -> {"jsonrpc":"2.0","id":7,"method":"Input.dispatchEvent","params":{"events":[{"type":"pointer_down","x":332,"y":208,"button":"left"},{"type":"pointer_up","x":332,"y":208,"button":"left"}]}}
14  <- {"jsonrpc":"2.0","id":7,"result":{"frame":14,"events":2}}
14  <- {"jsonrpc":"2.0","method":"Log.entryAdded","params":{"frame":14,"level":"info","message":"selected node-1"}}
15  -> {"jsonrpc":"2.0","id":8,"method":"Input.dispatchEvent","params":{"events":[{"type":"key_down","key":"Escape"},{"type":"text","text":"x"},{"type":"key_up","key":"Escape"}]}}
15  <- {"jsonrpc":"2.0","id":8,"error":{"code":-32000,"message":"the application did not handle event 1 (text)","data":{"index":1}}}
16  -> {"jsonrpc":"2.0","id":9,"method":"Renderer.captureFrame","params":{"path":"/run/user/1000/scryport/default/frames/1.rgba"}}
16  <- {"jsonrpc":"2.0","id":9,"result":{"frame":16,"width":640,"height":480,"format":"rgba8"}}
```

The `waitFrames` request (id 4) is read in frame 9 and answered in frame 11, after the later request (id 5), which was answered immediately. The `Log.subscribe` request (id 2) is read in frame 2, and its answer comes before the first entry. The `Input.dispatchEvent` request in frame 15 delivers the first event (`Escape` pressed, which the application handled), is refused at the second (index 1, `text`), and does not deliver the third (`Escape` released); the first event stays delivered. The frame file of id 9 holds 640 × 480 × 4 = 1,228,800 bytes, written before the answer.
