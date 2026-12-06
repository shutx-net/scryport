# scryport Phase 2 — Debug Protocol 仕様

> Status: Draft
>
> [init-plan.md](./init-plan.md) の Phase 2（内部検査レイヤー）を実装可能な粒度まで具体化する。
> [phase1.md](./phase1.md) の仕様と規約（出力形式、終了コード、期限、後始末、静的検査）を前提とし、本書で変更しない事項は Phase 1 に従う。
> 「暫定」と記した値は実装中の検証結果で見直してよい。
> 決定事項・受け入れ基準・事前検証の番号は、Phase 1 の D1、A1、S1 などと区別するため `P2-` を付ける。

## 1. 到達目標

対象アプリケーションに Debug Adapter（以下 Adapter）を組み込むと、AI コーディングエージェントが CLI だけで、Phase 1 の外部操作に加えて次の作業を完了できること。

1. Adapter が接続されたことを確認し、アプリと Adapter の情報、対応しているメソッドを取得する。
2. アプリ固有の状態を JSON で取得する。
3. シーンの構造を取得してノードの画面上の位置を求め、その位置をクリックする。
4. 入力の後、アプリが指定した数のフレームを描画し終えるまで待つ。常にアニメーションしているアプリでも、この待機は成立する。
5. FPS やフレーム時間などのメトリクスを取得する。

あわせて次を満たすこと。

- Adapter は任意である。Adapter を組み込んでいないアプリでは、Phase 1 の機能がそのまま動く。
- Adapter を組み込んだアプリでも、scryport の外で起動した場合（`SCRYPORT_DEBUG_SOCKET` が未設定）は何もしない。
- 3 の作業を、スクリーンショットを画像として解析せずに完了できる。

## 2. 決定事項

| # | 項目 | 決定 |
| --- | --- | --- |
| P2-D1 | メソッドの範囲 | 読み取り系の request/response のみとする: `Application.getInfo`、`Runtime.getState`、`Scene.getTree`、`Scene.getNode`、`Renderer.getMetrics`、`Renderer.waitFrames`。イベント購読（`Log.subscribe`）、`Renderer.captureFrame`、`Input.dispatchEvent`、`Window.getBounds`（ウィンドウの位置とサイズは X11 から得られる）、アプリ独自メソッドの呼び出し、状態の変更は扱わない |
| P2-D2 | 接続の向き | supervisor が `debug.sock` で待ち受け、Adapter がクライアントとして接続する。JSON-RPC の要求は supervisor から Adapter へ送る。接続の向きと要求の向きは逆になる |
| P2-D3 | 経路 | CLI → `ctl.sock` → supervisor → `debug.sock` → Adapter。CLI は Adapter に直接接続せず、Phase 1 と同じく状態を持たない |
| P2-D4 | プロトコル | JSON-RPC 2.0 を 1 行 1 メッセージ（NDJSON、UTF-8）で送る。公開仕様として独自のバージョン番号を持つ。Phase 1 の CLI ↔ supervisor の内部プロトコルとは別物である |
| P2-D5 | Adapter の同期 | Adapter はスレッドを持たない。アプリはメインループから毎フレーム 1 回 `poll` を呼び、要求の読み取り、処理、応答をその中で行う。状態はフレームの区切りで取得されるため一貫しており、アプリ側にロックは要らない |
| P2-D6 | 初期 Adapter | Odin ネイティブで実装する（`core:sys/posix` と `core:encoding/json` のみに依存）。C ABI 化と他言語版は Phase 4 で検討する |
| P2-D7 | 検証用アプリ | `fixtures/raylib-odin` を拡張し、Adapter を組み込んだデモとする。結合テストでは、`fixtures/echo` に Rust で書いた最小の Adapter を組み込んで使う |
| P2-D8 | スキーマの性格 | 標準メソッドは、結果の外枠と少数の共通フィールドだけを定める。状態やノード属性の中身はアプリが定義する |
| P2-D9 | 座標 | ノードの画面上の位置は、Adapter がウィンドウ左上を原点とするピクセル座標（`bounds`）で返す。supervisor はこれにメインウィンドウの位置を足し、スクリーン座標（`screen_bounds`）を付け加える |
| P2-D10 | 有効化 | Adapter は `SCRYPORT_DEBUG_SOCKET` が空でないときだけ接続する。Odin Adapter はコンパイル時の設定で丸ごと無効化でき、その場合はソケットのコードを生成しない |
| P2-D11 | 再接続 | Adapter は初期化時に 1 回だけ接続を試みる。失敗した場合や切断された場合は再接続せず、何もしない状態になる |
| P2-D12 | 公開仕様の文書 | Adapter 実装者向けのプロトコル仕様は `doc/debug-protocol.md` に英語で書く。`agent-guide.md` と同じく、外部の実装者とエージェントが読むためである。本書の §5 はその原案とする |

## 3. スコープ

### 3.1 含むもの

- supervisor による Adapter 接続の管理: 待ち受け、ハンドシェイク、切断の検出、状態の報告
- Debug Protocol の仕様と、P2-D1 の標準メソッド 6 つ
- CLI: `inspect state` / `inspect tree` / `inspect node` / `inspect metrics`、`wait adapter`、`wait frames`、`status` での Adapter 状態の表示
- Odin Adapter パッケージ
- `fixtures/echo` 用の Rust 製テスト Adapter（正常系と異常系）
- `fixtures/raylib-odin` への組み込み
- `agent-guide.md` への追記と、Adapter の組み込み手順書

### 3.2 含まないもの

P2-D1 で除外したメソッドとイベント通知、ノードを指定した入力（`click --node` など。§13）、MCP、Adapter の C ABI と他言語版（テスト用の Rust 版を除く）、1 セッションへの複数 Adapter の同時接続、scryport の外で起動したアプリへの接続（attach）、TCP などによるリモート接続。

## 4. アーキテクチャ

```mermaid
flowchart LR
    Agent[AI Agent] -->|exec| CLI[scryport CLI]
    CLI -->|JSON / ctl.sock| Sup[supervisor]
    Sup -->|X11| Xvfb
    Sup <-->|JSON-RPC / debug.sock| Adapter
    Adapter --- App[Target App]
    App -->|X11 / GLX| Xvfb
```

- supervisor は対象アプリを起動する前に `debug.sock`（0600）を作成して待ち受ける。アプリの起動時点でソケットが存在するため、Adapter は起動直後に接続できる。起動の競合も、Adapter が残す stale なソケットも生じない。
- 受け付けと Adapter との送受信は専用のスレッドで行う。CLI の要求を処理するスレッドは、Adapter への要求をこのスレッドに渡し、応答を待つ（Phase 1 §4 のスレッド方針に従う）。
- 同時に接続できる Adapter は 1 つである。接続中に別の接続が来た場合、supervisor はそれを直ちに閉じ、`supervisor.log` に記録する。接続が閉じた後の新しい接続は受け付ける（アプリが Adapter を初期化し直した場合）。
- 接続相手の uid は `SO_PEERCRED` で確認し、supervisor と異なれば閉じる。
- CLI ↔ supervisor の内部プロトコルには `inspect_*` などのコマンドを追加する。互換性は Phase 1 §4 のとおり保証しない。

### 4.1 Adapter の状態

supervisor は Adapter の状態を次のように管理し、`status` で報告する。

```mermaid
stateDiagram-v2
    [*] --> waiting: セッション開始
    waiting --> connected: 接続とハンドシェイクの完了
    waiting --> closed: ハンドシェイク失敗（version_mismatch / protocol_error）
    connected --> closed: 切断 / プロトコル違反
    closed --> connected: 新しい接続とハンドシェイクの完了
```

| 状態 | 意味 |
| --- | --- |
| `waiting` | まだ接続がない、またはハンドシェイク中。Adapter を組み込んでいないアプリは常にこの状態にある |
| `connected` | ハンドシェイクが完了し、要求を送れる |
| `closed` | 接続が閉じた。`reason` は `disconnected`、`protocol_error`、`version_mismatch` のいずれか |

ハンドシェイクには期限を設けない。ハンドシェイクは Adapter の `poll` の中で応答されるため、最初のフレームまで時間がかかるアプリでは `waiting` が続く。エージェントは `wait adapter` で待つ。

### 4.2 リポジトリ構成の追加

```
src/supervisor/adapter.rs   debug.sock の待ち受け、JSON-RPC クライアント、Adapter の状態
src/cli/inspect.rs          inspect 系コマンド
adapters/odin/scryport/     Odin Adapter パッケージ（アプリにはソースごと取り込む）
fixtures/echo/              Rust 製テスト Adapter を追加（フラグで有効化）
fixtures/raylib-odin/       Adapter を組み込む
doc/debug-protocol.md       Adapter 実装者向けのプロトコル仕様（英語）
```

`flake.nix` の `raylib-odin` は現在 `src = ./fixtures/raylib-odin` でビルドしている。Adapter パッケージもビルドに含めるため、`src` を `fixtures/raylib-odin` と `adapters/odin` を含む fileset に変え、Odin の collection で参照する（P2-S4 で確認する）。

## 5. Debug Protocol

### 5.1 トランスポート

- Unix domain stream socket を使う。パスは環境変数 `SCRYPORT_DEBUG_SOCKET` で Adapter に渡す（Phase 1 §6.2 で予約済み）。
- 1 メッセージは、改行（`\n`）で終わる 1 行の UTF-8 の JSON とする。JSON の中に生の改行を含めてはならない。
- 1 メッセージの上限は 16 MiB（暫定）とする。上限を超えた場合はプロトコル違反として扱う（§5.6）。

### 5.2 JSON-RPC の使い方

- 要求は supervisor から Adapter へのみ送る。`id` は supervisor が割り当てる正の整数である。
- Adapter からは応答のみを送る。Adapter からの通知（`id` のないメッセージ）は Phase 2 では定義しない。supervisor はこれを無視し、Phase 3 以降のイベント用に予約する。
- バッチ要求は使わない。Adapter はバッチに対応しなくてよい。
- supervisor は前の応答を待たずに、次の要求を送ることがある。Adapter は応答を要求の順に返さなくてよい（`Renderer.waitFrames` は、後から来た要求より後に応答しうる）。
- CLI の期限が過ぎた要求は、supervisor が待つのをやめる（見捨てる）。Adapter には取り消しを通知しない。見捨てた要求への応答が後から届いた場合、supervisor はそれを黙って捨てる。これはプロトコル違反ではない。

### 5.3 ハンドシェイクとバージョン

接続が確立すると、supervisor は最初に `Application.getInfo` を送る。

```json
{"jsonrpc":"2.0","id":1,"method":"Application.getInfo","params":{"protocol":1,"session":"default"}}
```

```json
{"jsonrpc":"2.0","id":1,"result":{"protocol":1,"adapter":{"name":"scryport-odin","version":"0.1.0"},"app":{"name":"scryport-raylib-odin","version":"0.1.0"},"methods":["Application.getInfo","Runtime.getState","Scene.getTree","Scene.getNode","Renderer.getMetrics","Renderer.waitFrames"]}}
```

- `protocol` は互換性のない変更で上げる整数で、Phase 2 では `1` とする。supervisor が対応していない値が返った場合、supervisor は接続を閉じ、状態を `closed`（`reason: version_mismatch`）にする。
- `methods` には Adapter が実装しているメソッドを列挙する（capability negotiation）。`Application.getInfo` は必須で、他は任意である。supervisor は `methods` にないメソッドを送らない。
- 互換性を保つ拡張（任意フィールドの追加など）では `protocol` を上げない。受け手は未知のフィールドを無視する。

### 5.4 標準メソッド

`Runtime.*`、`Scene.*`、`Renderer.*` の結果には、取得した時点のフレーム番号 `frame` を必ず含める。フレーム番号は `poll` を呼んだ回数とする。

#### `Runtime.getState`

アプリ固有の状態を返す。`params` はない。結果は `{"frame": N, "state": {...}}` で、`state` の中身はアプリが定義する JSON オブジェクトである。

#### `Scene.getTree`

アプリが公開するシーンのノードを、先行順のフラットな配列で返す。

| params | 意味 |
| --- | --- |
| `root` | 起点のノード ID。省略すると全体を返す |
| `depth` | 起点からの深さの上限。1 は起点直下のみを意味する。省略すると無制限 |
| `limit` | 返すノード数の上限。超えた分は返さず、`truncated` を `true` にする |
| `type` | ノード種別の完全一致で絞り込む |
| `label` | ラベルの部分一致（大文字と小文字を区別する）で絞り込む |

絞り込んだ場合も、各ノードの `parent` には元の親の ID を入れる。祖先のノードは結果に含めない。

```json
{"frame":1234,"nodes":[{"id":"node-1","type":"graph_node","parent":null,"label":"main.go","visible":true,"bounds":{"x":312,"y":188,"width":40,"height":40},"props":{"position":[0.0,1.5,2.0],"selected":false}}],"truncated":false}
```

| ノードのフィールド | 必須 | 意味 |
| --- | --- | --- |
| `id` | ○ | シーン内で一意な文字列。対象のオブジェクトが存在する限り、フレームをまたいで変わらないこと |
| `type` | ○ | ノード種別 |
| `parent` | ○ | 親ノードの ID。最上位なら `null` |
| `label` | | 人間が読める名前。`label` での絞り込みに使う |
| `visible` | | このフレームで描画されたか |
| `bounds` | | このフレームで描画された外接矩形。ウィンドウ左上を原点とするピクセル座標で表す。画面外にある場合や、位置を持たないノードでは省略する |
| `child_count` | | 子の数。`depth` の制限で子を省いた場合に付ける |
| `props` | | アプリが定義する属性 |

#### `Scene.getNode`

`params: {"id": "..."}` で指定したノードを 1 つ返す。結果は `{"frame": N, "node": {...}}` である。ノードが存在しない場合はエラー `-32001` を返す。

#### `Renderer.getMetrics`

```json
{"frame":1234,"fps":59.8,"frame_time_ms":{"last":16.7,"avg":16.7,"max":21.3},"extra":{"draw_calls":42}}
```

`fps` と `frame_time_ms` は、Adapter が `poll` を呼ばれた間隔から計算する。対象は直近 60 フレーム（暫定）である。`extra` には、アプリが定義する指標を任意で入れる。

#### `Renderer.waitFrames`

`params: {"count": N}`（1〜600）を受け取る。要求を受け取ってから `poll` が N 回呼ばれた時点で、`{"frame": M}` を返す。

### 5.5 エラー

JSON-RPC 2.0 の標準エラー（`-32700`、`-32600`、`-32601`、`-32602`、`-32603`）に加え、次を定める。

| コード | 意味 |
| --- | --- |
| `-32000` | アプリ側の処理の失敗（状態やシーンを取得するコールバックが失敗した） |
| `-32001` | 指定したノードが存在しない |

### 5.6 プロトコル違反

次の場合、supervisor は接続を閉じて状態を `closed`（`reason: protocol_error`）にし、応答待ちの要求をすべて `adapter_error` で終える。原因は `supervisor.log` に記録する。

- JSON として解析できない行、または上限を超えた行を受け取った
- JSON-RPC の応答として不正なメッセージを受け取った
- 一度も発行していない `id` への応答を受け取った（見捨てた要求への応答は §5.2 のとおり捨てるだけで、違反ではない）

違反ではなく単に接続が切れた場合（EOF やエラー）は、状態を `closed`（`reason: disconnected`）にする。応答待ちの要求は、アプリが終了していれば `app_exited` で、そうでなければ `adapter_not_connected` で終える。

### 5.7 Adapter の実装要件

言語を問わず、Adapter は次を満たす。

- `SCRYPORT_DEBUG_SOCKET` が未設定または空なら、何もしない。
- ソケットは close-on-exec にし、アプリが起動する子プロセスに引き継がない。
- 送受信はノンブロッキングで行い、`poll` がフレームを止めないようにする。書き切れなかった分は次の `poll` で送る。
- 送信には `MSG_NOSIGNAL` を付け、切断時の `SIGPIPE` でアプリを終了させない。
- 接続が切れたら（EOF やエラー）ソケットを閉じ、何もしない状態になる（P2-D11）。
- アプリのメモリを汚さない。たとえば Odin では、アプリの `context.temp_allocator` を解放せず、専用のアロケータを使う。

## 6. supervisor の変更

- `launch` で Xvfb を起動した後、アプリを起動する前に `debug.sock` を作成して待ち受ける。作成に失敗した場合は `launch` を失敗させる（`internal`）。
- Adapter との送受信を `adapter.log` に記録する。各メッセージは先頭 4 KiB までに切り詰め、ファイル全体は 16 MiB（暫定）を上限とする。Adapter の実装者が問題を調べるためのものである。
- Adapter とのやり取りは、アイドルタイムアウト（Phase 1 §5.3）の計時をリセットしない。CLI からの要求だけがリセットする。
- アプリが終了すると、接続は閉じて `closed` になる。この後の `inspect` 系は、Phase 1 §5.3 に従って `app_not_running` を返す。

## 7. CLI 仕様

Phase 1 §7 の共通規約に従う。JSON を 1 つだけ出力すること、期限を守ること、`exited` 状態では `app_not_running` を返すことなどである。

### 7.1 追加するコマンド

| コマンド | メソッド | 機能 |
| --- | --- | --- |
| `inspect state [--pointer PTR] [--output PATH]` | `Runtime.getState` | アプリ固有の状態を返す。`--pointer` は RFC 6901 の JSON Pointer で、指定した部分だけを返す |
| `inspect tree [--root ID] [--depth N] [--limit N] [--type T] [--label TEXT] [--output PATH]` | `Scene.getTree` | ノードの一覧を返す。`--limit` の既定は 200（暫定） |
| `inspect node <ID>` | `Scene.getNode` | ノードを 1 つ返す |
| `inspect metrics` | `Renderer.getMetrics` | メトリクスを返す |
| `wait adapter` | — | Adapter の状態が `connected` になるまで待つ |
| `wait frames [--count N]` | `Renderer.waitFrames` | アプリが N フレームを描画し終えるまで待つ。既定の N は 2（暫定。P2-S2 で決める） |

- `inspect` 系の出力では、Adapter が返したフィールドをそのまま返す。scryport が付け加えるのは `screen_bounds` だけであり、外部操作レイヤーで得た情報と Adapter が提供した情報を区別できる。
- `screen_bounds` は、`bounds` にメインウィンドウの位置を足したスクリーン座標である。そのまま `click` などに使える。メインウィンドウがない場合は `null` にする。
- `--output PATH` を指定すると、結果の全体をファイルに書き、stdout には要約（パス、`frame`、ノード数、`truncated`）だけを返す。大きな結果でトークンを消費しないためである。
- `wait adapter` は、状態が `closed` ならすぐに失敗する。`waiting` のまま期限を過ぎた場合は `timeout` を返す。待っている間にアプリが終了した場合は `app_exited` を返す。

```bash
scryport launch -- ./app
scryport wait adapter
scryport inspect tree --label main.go
scryport click 332 208                 # 返ってきた screen_bounds の中心
scryport wait frames
scryport inspect node node-1           # props.selected を確認する
```

### 7.2 `status` の追加フィールド

```json
{"adapter":{"state":"connected","reason":null,"protocol":1,"name":"scryport-odin","version":"0.1.0","app":{"name":"scryport-raylib-odin","version":"0.1.0"},"methods":["Application.getInfo","Runtime.getState"],"connected_at_ms":1796503867135}}
```

`waiting` の間、`state` と `reason` 以外のフィールドは `null` にする。

### 7.3 エラーコード

終了コードは増やさない（Phase 1 §7.2）。新しい `error.code` は既存の終了コードに割り当てる。

| `error.code` | 終了コード | 意味 |
| --- | --- | --- |
| `adapter_not_connected` | 3 | Adapter が `connected` でない。`details` に状態と `reason` を入れる |
| `method_not_supported` | 2 | Adapter がそのメソッドを `methods` で公開していない |
| `node_not_found` | 1 | 指定したノードが存在しない（JSON-RPC の `-32001`） |
| `adapter_error` | 1 | Adapter がエラーを返した、またはプロトコル違反（§5.6）で接続が閉じた。`details` に JSON-RPC のエラーを入れる |

既存のコードも次の場面で使う。

- Adapter のプロトコルが対応外の場合は `version_mismatch`（1）を返す。`details` には Adapter の `protocol` と、supervisor が対応している値を入れる。
- Adapter が期限までに応答しない場合（アプリがハングして `poll` を呼ばない場合など）は `timeout`（4）を返す。

判定の順序は、セッション → アプリの状態 → Adapter の状態 → メソッドの対応の順とする。

## 8. Odin Adapter

API の形は次を想定する（暫定。M3 で確定する）。

```odin
import sp "scryport:scryport"

sp.init({app_name = "my-app", app_version = "0.1.0", state = &app.state, scene = build_scene, metrics = extra_metrics})
defer sp.shutdown()

for !rl.WindowShouldClose() {
    update(&app)
    rl.BeginDrawing(); draw(&app); rl.EndDrawing()
    sp.poll() // 1 フレームに 1 回。EndDrawing の後に呼ぶ
}

build_scene :: proc(b: ^sp.Scene_Builder) {
    for &n in app.nodes {
        sp.node(b, id = n.id, type = "graph_node", label = n.name, bounds = screen_rect(n), props = &n.props)
    }
}
```

- `state` と `props` には任意の値のポインタを渡し、`core:encoding/json` の marshal で JSON にする。
- `Scene_Builder` は `depth`、`limit`、`type`、`label` の条件を Adapter 側で処理する。条件に合わないノードは JSON にしない。アプリは `sp.skip_children(b)` で、展開不要な部分木の走査を省略できる。
- `Renderer.getMetrics` と `Renderer.waitFrames` は、`poll` の呼び出しから Adapter が自ら実装する。アプリが何もしなくても公開される。
- `state` や `scene` を渡さなければ、対応するメソッドは `methods` に含まれない。
- `-define:SCRYPORT_ADAPTER=false` で無効化でき、その場合は全 API が空の手続きになる。既定値は、`ODIN_DEBUG` に連動させるかを含め P2-S1 で決める。

## 9. 検証用アプリ

### 9.1 `fixtures/echo`（Rust）

- `--adapter` を付けると、Rust 製の最小 Adapter を有効にする。このとき echo は 16 ms 周期のフレームループで `poll` を呼ぶ。
- 状態として、背景色、最後のクリック位置、受け取ったイベントの数を公開する。シーンとして、クリック位置のマーカーを `bounds` 付きのノードとして公開する。
- 異常系を再現するフラグを持つ: ハンドシェイクに応答しない（`poll` を呼ばない）、不正な JSON を返す、上限を超える行を返す、N 回目の要求で切断する、未対応の `protocol` を返す、一部のメソッドを公開しない。

### 9.2 `fixtures/raylib-odin`（Odin + raylib）

初期ユースケース（3D のグラフ可視化）に近いデモにする。Phase 1 §12.2 の操作（ドラッグで回転、ホイールでズーム、キーで視点をリセット）と A4 の確認内容はそのまま保つ。

- 立方体を複数（5 個程度）並べ、それぞれにラベルを付ける。
- クリックで立方体を選択し、色を変える。対象はレイとの交差判定で決める。ドラッグと区別するため、押下位置からほとんど動かずにボタンを離した場合だけを選択とする。
- 状態として、カメラ（yaw、pitch、距離）と、選択中のノードを公開する。
- シーンとして、立方体を `graph_node` として公開する。`bounds` は `GetWorldToScreen` で求めた外接矩形、`props` はワールド座標と選択状態とする。
- `--animate` を付けると、カメラをゆっくり回転させ続ける。`wait stable` が成立しない状況で、`wait frames` による同期を確認するためである。既定では回転しないため、A4 のテストの意味は変わらない。

## 10. セキュリティ

- `debug.sock` は 0600 とし、0700 のセッションディレクトリに置く。接続相手の uid も確認する（§4）。
- Adapter は環境変数がなければ何もしない。コンパイル時の設定で本番ビルドから除外できる（P2-D10）。
- supervisor は Adapter から来たデータを信用しない。サイズの上限と構文の検査を行い、不正なデータで supervisor が停止したり、Phase 1 の機能が影響を受けたりしないようにする。
- `inspect` の出力にはアプリの内部状態が含まれる。機密情報を公開しないのはアプリ側の責務であり、組み込み手順書にそう明記する。

## 11. 受け入れ基準

| # | 基準 | 確認方法 |
| --- | --- | --- |
| P2-A1 | Adapter を組み込んだ echo で、6 つのメソッドが CLI から仕様どおりの JSON で取得できる | 結合テスト |
| P2-A2 | Adapter を組み込んでいないアプリでは、Phase 1 の全テストがそのまま通る。`inspect` 系は `adapter_not_connected` を返し、`wait adapter` は `timeout` を返す | 結合テスト |
| P2-A3 | Adapter の異常（応答しない、不正な JSON、上限超過、途中の切断、プロトコルの不一致）に対して、CLI は期限内に §5.6 と §7.3 のエラーを返す。その間も Phase 1 のコマンドは従来どおり動く。期限切れの後に応答が届いても、接続は保たれる | 結合テスト（echo の異常系フラグ） |
| P2-A4 | ノードの `screen_bounds` の中心をクリックすると、アプリはそのノードがクリックされたと報告する | echo のマーカー、raylib の立方体 |
| P2-A5 | `wait frames` の直後に取得した状態とスクリーンショットが、直前の入力を反映している。常にアニメーションしているアプリでも、`sleep` なしで入力から確認までを行える | echo（`--animate`）、raylib |
| P2-A6 | Odin + raylib の fixture で、`inspect state` / `tree` / `node` / `metrics` が取得できる。ラベルで選んだ立方体をクリックし、選択状態の変化を `inspect node` で確認できる | 任意の Nix ジョブ（Phase 1 §12.2 と同じ扱い） |
| P2-A7 | `SCRYPORT_DEBUG_SOCKET` を空にして起動した fixture は接続を試みず、Adapter を無効にしてビルドした fixture はソケットのコードを含まない | 結合テスト、ビルド成果物の確認 |
| P2-A8 | `inspect tree` を毎秒呼び続けても、raylib fixture のフレーム時間が規定値（P2-S3 で決める）を超えない | 任意の Nix ジョブ |
| P2-A9 | 利用手順書だけを読んだエージェントが、raylib fixture で「ラベル X の立方体を選択し、選択されたことを確かめる」作業を、スクリーンショットを画像として解析せずに完了できる。Adapter を使わない場合と、操作回数とトークン消費量を比較して記録する | 実際のエージェントで試行 |

## 12. 実装順序

### M0 — 事前検証

| # | 検証内容 | 影響する決定 |
| --- | --- | --- |
| P2-S1 | Odin（flake で固定している dev-2026-11）の `core:sys/posix` で、AF_UNIX へのノンブロッキング接続と送受信（`MSG_NOSIGNAL`）ができるか。`core:encoding/json` で任意の値を marshal できるか。`#config` による無効化で、ソケットのコードが成果物から消えるか | P2-D6、P2-D10 |
| P2-S2 | XTEST で送った入力が、raylib アプリの状態と画面に反映されるまで何フレームかかるか（`EndDrawing` の後に `poll` を呼ぶ場合） | `wait frames` の既定値 |
| P2-S3 | Odin でノード 1 万個のシーンを JSON にする時間とサイズはどれくらいか | `--limit` の既定値、メッセージの上限、P2-A8 の規定値 |
| P2-S4 | Odin の collection で Adapter パッケージを参照する構成が、`src` を fileset に変えた Nix の sandbox ビルドで通るか | §4.2 |

### M1 — プロトコルと supervisor

- `doc/debug-protocol.md`
- `debug.sock` の待ち受け、JSON-RPC クライアント、ハンドシェイク、Adapter の状態、`adapter.log`
- `status` の `adapter` フィールド、`wait adapter`、§7.3 のエラーコード
- echo の Rust 製テスト Adapter（正常系と異常系）
- テスト: P2-A2、P2-A3

### M2 — 標準メソッドと CLI

- `inspect state` / `tree` / `node` / `metrics`、`wait frames`
- `screen_bounds`、`--pointer`、`--output`
- テスト: P2-A1、P2-A4、P2-A5（echo）

### M3 — Odin Adapter

- `adapters/odin/scryport` パッケージ
- raylib fixture への組み込み（ラベル付きの立方体、選択、常時アニメーション）
- `flake.nix` の変更と、任意の CI ジョブの拡張
- テスト: P2-A5（raylib）、P2-A6、P2-A7、P2-A8

### M4 — 仕上げ

- `agent-guide.md` への追記、Odin Adapter の組み込み手順書
- P2-A9 の試行
- 本書の暫定値と決定事項の更新

## 13. 未決事項

| 項目 | 決める時期 |
| --- | --- |
| ノードを指定した入力（`click --node ID` など） | P2-A9 の試行結果を見て判断 |
| `launch --wait-adapter`（ウィンドウと Adapter の両方を待つ） | M2 以降、試行結果を見て判断 |
| イベント通知（`Log.subscribe`）、`Renderer.captureFrame`、`Input.dispatchEvent`、アプリ独自メソッドの呼び出し | Phase 3 以降 |
| Adapter の C ABI 化と他言語版、アクセシビリティツリーとの共通化 | Phase 4 |
| Adapter の配布方法（ソースの取り込みか、パッケージ管理か） | リポジトリ公開前 |
| フレーム数、ノード数、メッセージの上限などの暫定値 | M0〜M2 の検証後 |
