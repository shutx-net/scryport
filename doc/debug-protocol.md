# scryport Debug Protocol

> Protocol version: **1**

The Debug Protocol lets scryport ask a running application questions about itself: its application state, its scene (the things it draws, with their positions on screen), and its rendering progress. The application embeds a small component, the **adapter**. The scryport supervisor is the **client** of the protocol. This document is the specification for people who write adapters. It is also the reference for agents that read what `scryport inspect` returns.

Words in capitals (MUST, SHOULD, MAY) have their usual RFC 2119 meaning.

## 1. Overview

- The adapter runs inside the application and calls one function, `poll`, once per frame from the application's main loop. The adapter has no threads. Reading requests, handling them and writing the answers all happen inside `poll`.
- The supervisor listens on a Unix domain socket and the adapter connects to it. Requests flow in the opposite direction: the supervisor sends JSON-RPC requests and the adapter answers.
- Adapters are optional, and they are inert unless the application was started by scryport.
- Version 1 contains six read-only methods. There are no events, no screenshots, no input injection and no application-specific methods.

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
- **Responses.** The adapter sends responses only. A response has exactly one of `result` and `error`. A response with neither, or with both, is invalid (section 8).
- **Notifications from the adapter** (messages without an `id`) are reserved for later versions. Version 1 does not define any. The supervisor ignores them, and this is not a violation. Adapters SHOULD NOT send them in version 1.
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

## 5. The frame counter and `poll`

Every `Runtime.*`, `Scene.*` and `Renderer.*` result carries `frame`, the **frame counter**: the number of times the adapter's `poll` has been called, counted from 1 for the first call. The adapter increments the counter at the start of `poll`, so a request read during a `poll` reports that poll's frame number.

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

## 7. Errors

Errors use the JSON-RPC shape `{"code": <int>, "message": "<text>", "data": <optional>}`.

| Code | Meaning |
| --- | --- |
| `-32700` | The line is not valid JSON. |
| `-32600` | The message is not a valid request object. |
| `-32601` | The method does not exist or is not implemented by this adapter. |
| `-32602` | Invalid params. |
| `-32603` | Internal error in the adapter. |
| `-32000` | The application failed to produce the state or scene (a callback failed), or the result would not fit the message cap (section 9, rule 8). |
| `-32001` | The requested node does not exist. |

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

Adapters SHOULD apply `Scene.getTree` filters and `limit` during the scene walk, so that a request costs time and memory in proportion to what it returns.

Application data returned through the protocol is visible to whoever can run `scryport inspect` for the session. Applications are responsible for not exposing secrets through `state` and `props`.

## 10. Example

`->` is supervisor to adapter and `<-` is adapter to supervisor. The numbers on the left are the frame counters of the polls in which each line is written or read.

```
 1  -> {"jsonrpc":"2.0","id":1,"method":"Application.getInfo","params":{"protocol":1,"session":"default"}}
 1  <- {"jsonrpc":"2.0","id":1,"result":{"protocol":1,"adapter":{"name":"scryport-odin","version":"0.1.0"},"app":{"name":"demo","version":"0.1.0"},"methods":["Application.getInfo","Runtime.getState","Scene.getTree","Scene.getNode","Renderer.getMetrics","Renderer.waitFrames"]}}
 7  -> {"jsonrpc":"2.0","id":2,"method":"Scene.getTree","params":{"label":"main","limit":10}}
 7  <- {"jsonrpc":"2.0","id":2,"result":{"frame":7,"nodes":[{"id":"node-1","type":"graph_node","parent":null,"label":"main.go","visible":true,"bounds":{"x":312,"y":188,"width":40,"height":40}}],"truncated":false}}
 9  -> {"jsonrpc":"2.0","id":3,"method":"Renderer.waitFrames","params":{"count":2}}
 9  -> {"jsonrpc":"2.0","id":4,"method":"Runtime.getState"}
 9  <- {"jsonrpc":"2.0","id":4,"result":{"frame":9,"state":{"selected":null}}}
11  <- {"jsonrpc":"2.0","id":3,"result":{"frame":11}}
12  -> {"jsonrpc":"2.0","id":5,"method":"Scene.getNode","params":{"id":"nope"}}
12  <- {"jsonrpc":"2.0","id":5,"error":{"code":-32001,"message":"node not found"}}
```

The `waitFrames` request (id 3) is read in frame 9 and answered in frame 11, after the later request (id 4), which was answered immediately.
