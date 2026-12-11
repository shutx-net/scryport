# scryport Phase 5 — Protocol Extension 仕様

> Status: Draft
>
> [init-plan.md](./init-plan.md) の Phase 5 として、ノードを指定した入力、Phase 4 の残課題の解消、Debug Protocol の拡張（`Renderer.captureFrame`、`Log.subscribe`、`Input.dispatchEvent`）を実装可能な粒度まで具体化する。Wayland、他の OS、操作の記録、aarch64 の CI、配布方式は扱わない（P5-D1）。
> [phase1.md](./phase1.md)、[phase2.md](./phase2.md)、[phase3.md](./phase3.md)、[phase4.md](./phase4.md) の仕様と規約（出力形式、終了コード、期限、後始末、静的検査）を前提とし、本書で変更しない事項はそれらに従う。既存の仕様を変えるのは、Phase 2 の P2-D1（読み取り系のみ）の改定（§6.2）、Debug Protocol の通知の定義（§6.4）、`adapter.log` に `Log.entryAdded` を記録しないこと（Phase 2 §6 の「送受信を記録する」の例外。§6.4）、`move`、`click`、`scroll` の引数の追加（§5）、`scryport mcp --help` の表示（§10.4）、MCP のツールの数と、`inspect_frame` の画像（[phase4.md](./phase4.md) P4-D3 の例外の拡大）、`x` と `y` の片方だけの指定を MCP の側で拒否すること（[phase4.md](./phase4.md) §5.6 の「型だけを検査する」の例外。§10.1）だけである。
> M1〜M7 の実装で決めたこと、仕様の文面から変えたこと、最終レビューの修正は §2.1 に記す。受け入れ基準の確認の結果は §13 に記録する。
> 決定事項と受け入れ基準の番号は、Phase 1〜4 と区別するため `P5-` を付ける。

## 1. 到達目標

1. AI エージェントが、Debug Adapter のシーンのノードの ID を指定して、ポインタの移動、クリック、ホイールの操作を行える。`screen_bounds` から中心の座標を計算する手間がなくなる（Phase 4 の P4-A12 の試行でエージェントが挙げた要望）。
2. アプリが Debug Adapter を通して、自分で描いたフレームの画像、ログ、入力イベントの受け取りを公開でき、エージェントが CLI と MCP からそれらを使える。
   - `Renderer.captureFrame`: アプリが描いたフレームを PNG で得る（X のスクリーンショットとは別の経路）。
   - `Log.subscribe`: アプリが Adapter に渡したログを、1 回ごとに終わる CLI のコマンドで読み、待てる。
   - `Input.dispatchEvent`: X を通さずに、アプリの入力処理へ直接イベントを渡す。
3. Phase 4 で残した 2 つの問題（`scryport mcp --help` に使えないフラグが出ること、MCP の取り消しの SIGKILL への切り替えと標準出力の書き込みの失敗による終了に自動テストがないこと）を解消する。

あわせて次を満たすこと。

- Debug Protocol は版 1 のままとし、新しいメソッドは capability negotiation で加える。新しいメソッドを持たない Adapter（Phase 2〜4 の Adapter）は、そのまま動く（§6.1）。
- 新しいメソッドは、アプリが使うと決めたとき（コールバックを渡したとき）だけ公開される。既存のアプリと検証用アプリの既定の振る舞いは変わらない（P5-D10）。
- 既存のコマンドの出力と終了コードは、§5 の追加のフィールドを除いて変えない。Phase 1〜4 のテストファイルは、P5-A12（§13）で挙げる変更（`tests/mcp.rs` のツールの一覧と数）を除いて変えない。

## 2. 決定事項

| # | 項目 | 決定 |
| --- | --- | --- |
| P5-D1 | 範囲 | (1) ノードを指定した入力（§5）、(2) Phase 4 の残課題のうち、`scryport mcp --help` の表示と、SIGKILL への切り替えと標準出力の書き込みの失敗の自動テスト（§10.4、§10.5）、(3) Debug Protocol の `Renderer.captureFrame`、`Log.subscribe`、`Input.dispatchEvent`（§6）に限る（利用者の決定）。Phase 4 の残課題のうち、`SO_NOSIGPIPE` の分岐の確認と、旧版の `initialize` の実クライアントでの確認は扱わない。init-plan §7 の残りの案（`Window.getBounds`）とアプリ独自メソッドの呼び出しは扱わない（§3.2 に理由。利用者に提案として示す）。Wayland、他の OS、操作の記録、aarch64 の CI、配布方式は扱わない |
| P5-D2 | 依存 | crates.io の crate を加えない。PNG の書き出しは既存の `png`、正規表現は既存の `regex`、JSON は既存の `serde_json` で扱う。`Cargo.lock` は変わらない |
| P5-D3 | 版 | Debug Protocol の版（`DEBUG_PROTOCOL`）は 1 のまま上げず、新しいメソッドは任意のメソッドとして `methods` に載せる（capability negotiation。`doc/debug-protocol.md` §4 の「互換性を保つ拡張では版を上げない」に従う）。版を上げると、supervisor のハンドシェイクは版の一致を求めるので、既存のすべての Adapter が `version_mismatch` になる。CLI ↔ supervisor の `PROTOCOL_VERSION` も 1、パッケージの版も 0.1.0 のまま変えない。Phase 2 と Phase 3 も supervisor にコマンドを加えて版を上げなかった（[phase3.md](./phase3.md) P3-D12 と同じ判断）。古い supervisor の扱いは §7.6 に書く。Adapter の版（`scryport-odin`、`scryport-c`、echo の `0.1.0`）も変えない（未公開のため。既存のテストが版を確かめている） |
| P5-D4 | ノードを指定した入力 | `move`、`click`、`scroll` に `--node ID` を加える。supervisor が `Scene.getNode` でノードを取得し、`screen_bounds` の中心を求めて、その位置に従来どおり XTEST で入力する（§5）。`drag` には加えない（§3.2） |
| P5-D5 | ノード指定の失敗 | 新しいエラーコードも終了コードも加えない。失敗はすべて既存のエラーコード（`adapter_not_connected`、`version_mismatch`、`method_not_supported`、`node_not_found`、`out_of_bounds`、`window_not_found`、`adapter_error`、`timeout`、`app_not_running`）に対応付ける（§5.3） |
| P5-D6 | 状態の変更（P2-D1 の改定） | P2-D1 の「読み取り系のみ。状態の変更は扱わない」を、`Input.dispatchEvent` に限って改める。`Input.dispatchEvent` はアプリの入力処理にイベントを渡し、その結果としてアプリの状態が変わる。ほかの新しいメソッド（`captureFrame`、`Log.subscribe`）は読み取り系である。アプリ独自メソッドの呼び出し（任意の状態の変更）は引き続き扱わない（§6.2） |
| P5-D7 | イベントの届け方 | supervisor が、ハンドシェイクの直後に `Log.subscribe` を送り、Adapter からの通知 `Log.entryAdded` をセッションごとのバッファ（最大 10,000 件、メッセージの合計 8 MiB。超えると古いものから捨てる）に、通し番号（`seq`）を付けてためる。CLI の `inspect log` は番号を指定して読み、`wait log` は条件に合う項目が来るまで待つ。バッファから捨てた件数は `missed` で、Adapter の側で捨てた件数は項目の `dropped` で知らせる（§6.4、§7.3） |
| P5-D8 | 画像の転送 | `Renderer.captureFrame` の画像は、JSON-RPC のメッセージに入れず、supervisor が指定したセッションディレクトリの中のファイルに、Adapter が生の RGBA8 で書く。base64 でメッセージに入れると、16 MiB の上限に収まるのは約 3.1 メガ画素まで（1920×1080 は収まるが、2560×1440 は収まらない）であり、`launch` の画面の大きさには上限がないからである（§6.3） |
| P5-D9 | 入力イベント | `Input.dispatchEvent` のイベントは、`pointer_move`、`pointer_down`、`pointer_up`、`wheel`、`key_down`、`key_up`、`text` の 7 種類に限る。座標はウィンドウの左上を原点とする画素で、`bounds` と同じである。1 回の要求で 1〜64 個のイベントを順に渡す。アプリが扱わない種類は、アプリが拒否し、要求は失敗する（§6.5） |
| P5-D10 | Adapter での提供の条件 | 新しいメソッドは、アプリが対応するコールバックや設定を渡したときだけ `methods` に載る。C は `scryport_config` の末尾に `capture`、`dispatch`、`log` を加え、0 または `NULL` なら提供しない。Odin は `Config` に同じ 3 つを加える。既存のアプリは変更なしで従来どおりに動く（§8） |
| P5-D11 | 検証用アプリ | echo（Rust のテスト用 Adapter は `fixtures/echo/src/adapter.rs`）は `--adapter-ext` で、C の検証用アプリは `--ext` で、新しいメソッドを公開する。どちらも指定しなければ従来どおり 6 メソッドであり、版 1 の Adapter として新しいコマンドの `method_not_supported` を確かめるのに使う。`fixtures/raylib-odin` は変えない（§9.3） |
| P5-D12 | Odin Adapter の検査 | Odin Adapter の単体テスト（`adapters/odin/scryport/scryport_test.odin`）を、`flake.nix` の `checks.odin-adapter` で実行する。これまで単体テストはどの CI のジョブでも実行されておらず、`raylib-odin` ジョブは `continue-on-error` なので、Odin Adapter の新しいメソッドを必須ジョブ（`test` の `nix flake check`）で確かめるためである。ワークフローは変えない（§11） |
| P5-D13 | MCP | 新しい CLI のコマンド（`dispatch`、`wait log`、`inspect frame`、`inspect log`）に 1 つずつツールを加え、30 個にする（P4-D6 の 1 対 1 の対応を保つ）。`click`、`move`、`scroll` のツールに `node` を加える。`inspect_frame` の結果には、`screenshot` と同じく PNG を画像として添える（P4-D3 の例外を広げる。§10.1） |
| P5-D14 | Phase 4 の残課題 | `scryport mcp --help` には `--session` と `--timeout` を出さない（引数としては従来どおり受け取り、`usage` にする）。SIGKILL への切り替えは、猶予の時間をサーバーの値（本番は 20 秒の定数）にして、単体テストで短い猶予と SIGTERM を無視する子プロセスで確かめる。利用者に見える設定（環境変数、フラグ、cargo の feature）は加えない。標準出力の書き込みの失敗による終了は、結合テストで、サーバーの標準出力の読み口を閉じて確かめる（§10.4、§10.5） |
| P5-D15 | 文書 | `debug-protocol.md`（新しいメソッドと通知）、`agent-guide.md`、`mcp.md`、`c-adapter.md`、`odin-adapter.md` を更新し、`init-plan.md` のロードマップに Phase 5 を加える。`phase2.md` と `phase4.md` には、改めた決定と解消した未決事項への注記を加える |

### 2.1 実装中に確定した事項

以下は、仕様の文面が決めていなかったこと、または実装で文面と違う扱いにしたことである。本文の該当箇所も実装に合わせて直す。各フェーズの結果をもとに、M7 の後の仕上げで記入する。

| # | 項目 | 決定 | 理由 |
| --- | --- | --- | --- |

## 3. スコープ

### 3.1 含むもの

- `move`、`click`、`scroll` の `--node`（§5）と、シナリオのステップと MCP のツールでの同じ指定
- Debug Protocol の `Renderer.captureFrame`、`Log.subscribe`（通知 `Log.entryAdded`）、`Input.dispatchEvent`（§6）
- CLI の `inspect frame`、`inspect log`、`wait log`、`dispatch`（§7）と、それぞれの MCP のツール（§10）
- supervisor のログのバッファ（§7.3）
- C、Odin、Rust（echo）の 3 つの Adapter の実装（§8）と、echo と C の検証用アプリの拡張（§9）
- `scryport mcp --help` の表示の修正と、SIGKILL への切り替えと標準出力の書き込みの失敗の自動テスト（§10.4、§10.5）
- Odin Adapter の単体テストの `nix flake check` への追加（P5-D12）
- 文書: P5-D15 のとおり

### 3.2 含まないもの

| 項目 | 理由 |
| --- | --- |
| `Window.getBounds` | X11 からウィンドウの位置と大きさが得られ、scryport はすでに `windows`、`status` の `window`、`screen_bounds` の計算で使っている（P2-D1 の理由と同じ）。Adapter に問い合わせても新しい情報がない。Wayland のように外から位置が得られない環境を扱うときに再検討する（§15） |
| アプリ独自メソッドの呼び出し（例: `App.call` で任意の名前と引数を渡す） | 任意の状態の変更を許す最も広い拡張であり、名前の空間、引数の検査、エージェントが呼べるメソッドとその引数を知る方法（説明やスキーマの公開）の設計が要る。Phase 5 は、状態の変更を入力という狭く定義された経路（`Input.dispatchEvent`）に限る。試行での要望もない。時刻と乱数の種の制御（init-plan §12）とあわせて再検討する（§15） |
| `Log.unsubscribe`、ログ以外のイベント（シーンの変化の通知など） | supervisor が接続のたびに自動で購読し、CLI は読むだけなので、購読の解除は要らない。ほかのイベントは要望がない |
| `drag --node`（ノードを始点や終点にするドラッグ） | `drag` は 2 点を取り、一方だけをノードにする書き方では、位置引数の座標がどちらの点を指すかが曖昧になる（MCP の名前付きの引数から位置引数への変換でも取り違えが起きうる）。ノードからノードへのドラッグの要望も試行もない。`inspect tree` の `screen_bounds` から座標を求めれば足りる（§15） |
| `dispatch --node` | `dispatch` の座標はウィンドウの左上が原点であり、`inspect tree` の `bounds` をそのまま使える。`--node` は X の入力（§5）に限る |
| `fixtures/raylib-odin` の変更 | `raylib-odin` ジョブは `continue-on-error` で、検証の根拠にできない（Odin Adapter は P5-D12 の単体テストで確かめる）。raylib はフレームを表示した後（`EndDrawing` の後）に `poll` を呼ぶので、既定のフレームバッファの内容を `captureFrame` のコールバックで読むことは保証されない（OpenGL の後ろのバッファの内容は表示の後で未定義）。画面の比較の基準画像（`raylib_visual`）を変えないためにも、描き方を変えない |
| ログのファイルへの保存、`test` のアーティファクトへのログの書き出し | バッファはメモリだけに置く。`test` は従来どおり `*.log`（アプリの標準出力などと `adapter.log`）をコピーする。要望があれば検討する（§15） |
| Wayland、Windows、macOS、操作の記録、aarch64 での CI、配布方式 | 利用者の決定（P5-D1） |
| Phase 4 の残課題のうち、`SO_NOSIGPIPE` の分岐と、旧版の `initialize` の実クライアントでの確認 | 利用者の決定（P5-D1） |

## 4. アーキテクチャ

```mermaid
flowchart LR
    Agent[AI agent / MCP client] -->|exec or MCP| CLI[scryport CLI]
    CLI -->|JSON / ctl.sock| Sup[supervisor]
    Sup -->|XTEST: click --node| Xvfb
    Sup <-->|JSON-RPC / debug.sock| Adapter[Debug Adapter: Odin, C or echo]
    Adapter -->|Log.entryAdded| Sup
    Adapter -->|raw RGBA file in the session directory| Frames[(frames/)]
    Frames --> Sup
    Adapter --- App[Target App]
```

- `--node` の入力は supervisor の中で閉じる。supervisor は `Scene.getNode` の結果からクリックの位置を求め、従来の入力の経路（XTEST）で送る。
- ログの通知は Adapter から supervisor へ一方向に流れる。supervisor がバッファにためて、CLI の要求に答える。CLI のプロセスは従来どおり状態を持たない。
- フレームの画像は、Adapter がセッションディレクトリの `frames/` にファイルとして書き、supervisor が読んで PNG に変換する。

### 4.1 リポジトリ構成の追加

```
src/cli/events.rs             dispatch のイベントの JSON の検査と正規化
src/supervisor/logbuf.rs      supervisor のログのバッファ
tests/p5_support/             Phase 5 の結合テストの補助
tests/mcp_shutdown.rs         mcp --help、標準出力の書き込みの失敗による終了
tests/node_input.rs           --node の入力（echo、C の検証用アプリ、シナリオ、MCP）
tests/adapter_frame_dispatch.rs  inspect frame と dispatch（echo）
tests/adapter_log.rs          inspect log と wait log（echo）
tests/c_adapter_ext.rs        C の Adapter の新しいメソッド（C の検証用アプリの --ext）
```

## 5. ノードを指定した入力

### 5.1 対象のコマンドと引数

| コマンド | 追加 | 同時に使えないもの |
| --- | --- | --- |
| `move [X Y] [--node ID]` | `--node ID` | `X Y`、`--window` |
| `click [X Y] [--node ID] [--button B] [--count N] [--hold-ms MS]` | `--node ID` | `X Y`、`--window` |
| `scroll DIRECTION [--node ID] [--count N]` | `--node ID` | `--at`、`--window` |

- `move` と `click` の `X Y` は、`--node` がないときだけ必須である。`--node` と `X Y` または `--window` を同時に指定すると `usage`（終了コード 2）になる。`scroll` の `--node` と `--at` または `--window` も同じである。
- `ID` は `-` で始まってもよい（`inspect node` と同じく `allow_hyphen_values`）。
- `drag` には加えない（§3.2）。

### 5.2 位置の求め方

supervisor は、次の順に検査して位置を求め、その位置に従来の手順で入力する。1 つの期限（`--timeout`）の中で、ノードの取得と入力を行う。

1. セッション、アプリの状態（`app_not_running`）、Adapter の状態（`adapter_not_connected`、`version_mismatch`）、`Scene.getNode` の公開（`method_not_supported`）を、`inspect node` と同じ順で確かめる（Phase 2 §7.3）。
2. `Scene.getNode` を `{"id": ID}` で送る。ノードがなければ `node_not_found`。
3. ノードの `visible` が `false` なら、`out_of_bounds`（`reason` は `not_visible`）。`visible` がなければ見えているものとする。
4. `bounds` がない（`null` を含む）なら、`out_of_bounds`（`reason` は `no_bounds`）。Debug Protocol では、位置を持たないノードと画面の外のノードは `bounds` を省く。
5. `bounds` の `x`、`y`、`width`、`height` のいずれかが有限の数でなければ、`adapter_error`（`reason` は `invalid_result`）。`width` か `height` が 0 以下なら、`out_of_bounds`（`reason` は `empty_bounds`）。
6. メインウィンドウがなければ、`window_not_found`（`resize` と同じ「there is no main window」）。
7. `screen_bounds`（`bounds` にメインウィンドウの位置を足したもの。Phase 2 §7.1）の中心を、`cx = floor(x + width / 2)`、`cy = floor(y + height / 2)` で求める。値が整数なら、`agent-guide.md` の整数除算と同じ結果になる。小数の `bounds` もこの式で扱う。
8. 中心が画面の外なら、従来の `out_of_bounds`（`details` は従来の `x`、`y`、`screen` に `node` を加えたもの）。
9. 従来の `move`、`click`、`scroll --at` と同じ手順で、その位置に入力する（`click` はポインタを移してフォーカスを合わせてから押す。`scroll` はポインタを移してからホイールを回す）。

- 位置はノードを取得した時点のフレーム（結果の `frame`）のものである。取得から入力までの間にノードが動けば、古い位置に入力する。これは、エージェントが `screen_bounds` を自分で使う場合と同じである。動き続けるシーンでは、結果の `node.frame` と、入力の後の `wait frames` と `inspect` で確かめる。
- 失敗した場合は、何も入力しない。

### 5.3 失敗の扱い

| 場面 | `error.code` | 終了コード | `details` |
| --- | --- | --- | --- |
| セッションがない | `session_not_found` | 3 | |
| アプリが終了している | `app_not_running` | 5 | 従来どおり |
| Adapter がない、接続していない（`waiting`、`closed`） | `adapter_not_connected` | 3 | `{state, reason}` |
| Adapter の版が対応外 | `version_mismatch` | 1 | 従来どおり |
| Adapter が `Scene.getNode` を公開していない | `method_not_supported` | 2 | `{method: "Scene.getNode"}` |
| ノードがない | `node_not_found` | 1 | JSON-RPC のエラーに `node` を加えたもの |
| ノードが見えていない（`visible: false`） | `out_of_bounds` | 2 | `{node, frame, reason: "not_visible"}` |
| ノードに `bounds` がない（`screen_bounds` が付かない） | `out_of_bounds` | 2 | `{node, frame, reason: "no_bounds"}` |
| `bounds` の幅か高さが 0 以下 | `out_of_bounds` | 2 | `{node, frame, reason: "empty_bounds", bounds}` |
| `bounds` の値が数でない | `adapter_error` | 1 | `{node, frame, reason: "invalid_result", bounds}` |
| メインウィンドウがない（`screen_bounds` が `null`） | `window_not_found` | 1 | `{node, frame}` |
| 中心が画面の外 | `out_of_bounds` | 2 | `{x, y, screen, node}` |
| Adapter が期限までに応答しない | `timeout` | 4 | 従来どおり |
| Adapter がほかのエラーを返した | `adapter_error` | 1 | 従来どおり |

- ノードの位置が使えないことを `out_of_bounds` にまとめたのは、どれも「画面上に入力できる点がない」という同じ状況で、エージェントの次の行動（別のノードを選ぶ、スクロールして表示する）も同じだからである。`reason` で区別できる。
- エラーコードは増やさないので、`ErrorCode::ALL`（25 個）と終了コードの表は変わらない。

### 5.4 出力

成功の出力は、従来のフィールドに `node` を加えたものである。

```json
{"ok":true,"session":"default","position":{"x":250,"y":240},"button":"left","count":1,"node":{"id":"box-1","frame":812,"screen_bounds":{"x":190,"y":180,"width":120,"height":120}}}
```

- `node.frame` はノードを取得したフレーム、`node.screen_bounds` は位置を求めた矩形である。`--node` を使わない場合の出力は変わらない。
- `scroll` の `position` は、`--at` の場合と同じく、ホイールを回した位置である。

### 5.5 シナリオと MCP

- シナリオのステップでも `--node` を使える（`"run": ["click", "--node", "box-1"]`）。ステップは CLI と同じ引数解析で読むので、組み合わせの誤りは読み込み時の `usage`（Pointer は `/steps/<i>/run`）になる。Adapter が必要なので、先に `wait adapter` を置く。
- MCP の `move`、`click`、`scroll` のツールに `node`（文字列 → `--node`）を加える。`move` と `click` の `x`、`y` は必須でなくなる（`required` から外す）。`node` と座標の組み合わせの検査は CLI が行い、`x` と `y` の片方だけの指定は MCP の側で拒否する（§10.1）。

## 6. Debug Protocol の拡張

### 6.1 版と capability negotiation

- `protocol` は 1 のままである。§6.3〜§6.5 のメソッドは任意のメソッドであり、Adapter は実装したものだけを `methods` に載せる。supervisor は `methods` にないメソッドを送らない（従来どおり）。
- `methods` は次の順に並べる（提供しないものは除く）: `Application.getInfo`、`Runtime.getState`、`Scene.getTree`、`Scene.getNode`、`Renderer.getMetrics`、`Renderer.waitFrames`、`Renderer.captureFrame`、`Input.dispatchEvent`、`Log.subscribe`。
- Adapter からの通知は、`Log.entryAdded` だけを定義する。Adapter は、`Log.subscribe` に応答した後だけこれを送る。ほかの通知は従来どおり予約であり、supervisor は無視する（echo の異常系の `notify` が送る `Log.message` も無視される）。
- 互換性:
  - 新しいメソッドを持たない Adapter に `inspect frame`、`inspect log`、`wait log`、`dispatch` を使うと、`method_not_supported`（終了コード 2、`details.method` はメソッド名）になる。`--node` は版 1 の `Scene.getNode` だけを使うので、Phase 2〜4 の Adapter でも動く。
  - Phase 4 以前の supervisor は `Log.subscribe` を送らないので、新しい Adapter は通知を送らない。新しいメソッドも呼ばれない。

### 6.2 状態の変更（P2-D1 の改定）

P2-D1 は、Debug Protocol を読み取り系の要求と応答に限り、状態の変更を扱わないと決めた。Phase 5 では、`Input.dispatchEvent` に限ってこれを改める。`Input.dispatchEvent` は、アプリの入力処理にイベントを渡す。アプリはそのイベントを、利用者の入力と同じように処理し、その結果として状態が変わる。プロトコルが状態を直接書き換えることはない。

XTEST による入力（`click` など）との違いと使い分けは次のとおりである。

| 項目 | XTEST（`move`、`click`、`drag`、`scroll`、`key`、`type`） | `Input.dispatchEvent`（`dispatch`） |
| --- | --- | --- |
| 経路 | X サーバーを通る。利用者の操作と同じ経路 | Adapter からアプリの入力処理へ直接渡る。X サーバーを通らない |
| ポインタとフォーカス | 実際のポインタが動き、クリックでフォーカスが移る | ポインタもフォーカスも変わらない。ほかのウィンドウには届かない |
| 座標 | 画面の座標（`--window` ならウィンドウの相対） | ウィンドウの左上が原点（`bounds` と同じ） |
| キー | X のキーマップでキーコードに変換する。キーマップにないキーは `unknown_key` | キー名（X の keysym の名前）をアプリに渡す。キーマップは使わない。`text` は ASCII 以外も渡せる |
| 届く時点 | X のイベントとして、アプリが次に読んだとき | `poll` の中でコールバックに渡る（結果の `frame`） |
| 必要なもの | なし（Adapter のないアプリにも使える） | Adapter と、アプリの `dispatch` のコールバック |
| 確かめられること | 利用者の操作からアプリの反応までの全体 | アプリの入力処理より後の部分 |

- 利用者の操作の再現と回帰テストには、XTEST を使う。`dispatch` は、X の経路が使えない場合（ウィンドウの外の座標や、キーボード配列にない文字）、フォーカスやポインタを動かしたくない場合、入力が届くフレームを確定したい場合に使う。
- `dispatch` が成功しても、X の経路での入力が正しく動くことは示さない。

### 6.3 `Renderer.captureFrame`

アプリが描いたフレームの画像を得る。

#### 大きさと転送の方式

Debug Protocol の 1 メッセージの上限は 16 MiB（16,777,216 バイト）である（Phase 2 §5.1）。RGBA8 の画素を base64 でメッセージに入れた場合の大きさは次のとおりで、JSON の外枠を除いても約 3.1 メガ画素（生のデータで 12,582,912 バイト）を超えると収まらない。

| 画面 | RGBA8 | base64 | 16 MiB に |
| --- | --- | --- | --- |
| 1280×800（`launch` の既定） | 4,096,000 | 5,461,336 | 収まる |
| 1920×1080 | 8,294,400 | 11,059,200 | 収まる |
| 2560×1440 | 14,745,600 | 19,660,800 | 収まらない |
| 3840×2160 | 33,177,600 | 44,236,800 | 収まらない |

`launch` の `--width` と `--height` には上限がない。C の Adapter は libc だけに依存するので圧縮（PNG の deflate）を持たず、圧縮しない PNG は生のデータと同じ大きさである。メッセージを分割する方式は往復が増え、共有メモリ（`memfd` と `SCM_RIGHTS`）は 3 つの Adapter すべてに fd の受け渡しを要する。そこで、supervisor が指定したセッションディレクトリの中のファイルに、Adapter が生の RGBA8 を書く方式とする。Adapter と supervisor は同じ利用者で同じ計算機の上にあり（Unix ドメインソケットの前提）、`XDG_RUNTIME_DIR` は通常メモリ上のファイルシステムである。

#### 要求と結果

```json
{"jsonrpc":"2.0","id":7,"method":"Renderer.captureFrame","params":{"path":"/run/user/1000/scryport/default/frames/3.rgba"}}
{"jsonrpc":"2.0","id":7,"result":{"frame":812,"width":640,"height":480,"format":"rgba8"}}
```

- `params.path` は、supervisor がセッションディレクトリの `frames/`（0700）の中に選んだ、まだ存在しないファイルの絶対パスである。
- Adapter はアプリのコールバックから画素を受け取り、そのパスにファイルを作って書く。ファイルは `O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC`、モード 0600 で作り、既存のファイルやシンボリックリンクには書かない。内容は、上の行から順に、1 行あたり `width × 4` バイト（R、G、B、A の順、行の間に詰め物なし）、合計 `width × height × 4` バイトである。書き終えて閉じてから応答する。
- 結果は `{"frame": N, "width": W, "height": H, "format": "rgba8"}` である。`format` は版 1 では `rgba8` だけである。
- 幅と高さは 1 以上で、画素数（`width × height`）は 2^26（67,108,864。RGBA8 で 256 MiB）以下である。`compare` が読む PNG の上限と同じである（Phase 3 §5.1）。
- エラー（`-32000`）: コールバックが失敗した、または画素を渡さなかった（"the application failed to produce a frame"）、画素数が 2^26 を超える（"the frame is too large"）、幅か高さが 1 未満、または行の間隔の絶対値が `width × 4` より小さい（"the frame size is invalid"）、ファイルを書けなかった（"the frame could not be written: <理由>"）。失敗した場合、Adapter は書きかけのファイルを消す。`params.path` が文字列でなければ `-32602`。
- ファイルへの書き込みは `poll` の中で行う。640×480 で 1.2 MB、1920×1080 で 8.3 MB の書き込みであり、メモリ上のファイルシステムでは数 ms である。

#### supervisor の処理

- supervisor は、結果の `width`、`height` が 1 以上の整数で画素数が上限以下であること、`format` が `rgba8` であること、`path` が通常のファイル（シンボリックリンクでない）で大きさが `width × height × 4` であることを確かめ、読み込んで PNG（RGBA8）に書く。PNG の置き場所は `screenshot` と同じである（`--output`、なければセッションディレクトリの `shots/` の通し番号）。
- 確かめられなかった場合は `adapter_error`（`details.reason` は `invalid_frame`、`details.message` に理由）。
- 生のファイルは、成功しても失敗しても消す。期限を過ぎて見捨てた要求に Adapter が後から書いたファイルは、セッションの終了時にディレクトリごと消える。

### 6.4 `Log.subscribe` と `Log.entryAdded`

アプリが Adapter に渡したログを supervisor に送る。

```json
{"jsonrpc":"2.0","id":2,"method":"Log.subscribe","params":{}}
{"jsonrpc":"2.0","id":2,"result":{"frame":3}}
{"jsonrpc":"2.0","method":"Log.entryAdded","params":{"frame":3,"level":"info","message":"started"}}
{"jsonrpc":"2.0","method":"Log.entryAdded","params":{"frame":120,"level":"warn","message":"selected box-1","dropped":12}}
```

#### Adapter の側

- アプリはログを 1 件ずつ Adapter に渡す（C は `scryport_log`、Odin は `sp.log`）。1 件は、水準（`debug`、`info`、`warn`、`error`）とメッセージ（UTF-8 の文字列）である。
- Adapter は、`Log.subscribe` を受けるまでも、受けた後も、渡されたログをキューにためる。キューは最大 1,000 件で、あふれたログは捨てて件数を数える。`init` の前、Adapter が接続していない（`SCRYPORT_DEBUG_SOCKET` がない、接続に失敗した、切断した）場合、`log` を有効にしていない場合（P5-D10）は何もしない。scryport の外で起動したアプリにログがたまり続けることはない。
- `Log.subscribe` を受けたら、その応答を送り、以後の `poll` でキューのログを古い順に `Log.entryAdded` の通知として送る。1 回の `poll` で送るのは最大 256 件で、未送信のデータが 1 MiB 以上あるときは送らない。こうして、ログが多くても未送信のデータの上限（64 MiB。超えると接続を捨てる）に達しないようにする。
- `params` は `{"frame", "level", "message"}` と、あれば `"dropped": K`（K は 1 以上）である。`dropped` は、その項目をキューに入れる前に、キューがあふれて捨てた件数（前に `dropped` を付けた項目より後の分）である。件数は、捨てた後に最初にキューに入った項目に付く。捨てた後にログが渡されなければ、件数は次のログが渡されるまで送られない。`frame` は `log` が呼ばれたときのフレームの番号（それまでの `poll` の回数）である。
- メッセージが 65,536 バイトを超える場合は、UTF-8 の境界まで戻して 65,536 バイト以下に切り、U+2026（`…`）を付ける。不正な UTF-8 は U+FFFD に置き換える。
- `Log.subscribe` の `params` は空のオブジェクトである。結果は `{"frame": N}`。2 回目以降も同じ結果を返す（購読は 1 つだけ）。

#### supervisor の側

- supervisor は、ハンドシェイクが成功し、`methods` に `Log.subscribe` があれば、Adapter の状態を `connected` にする前に `Log.subscribe` を送る。CLI から見て `connected` になった時点で、購読は送ってある。
- `Log.entryAdded` は、その接続で `Log.subscribe` を送った後だけ受け付ける。`params` がオブジェクトで、`frame` が 0 以上の整数、`level` が 4 つの水準のいずれか、`message` が文字列、`dropped` があれば 1 以上の整数のときだけ、バッファに加える。そうでなければ捨て、`adapter.log` に 1 行記録する（プロトコル違反にはしない。Adapter を閉じると以後のすべてが使えなくなるため）。
- 各項目に、セッションの中で 1 から始まる通し番号 `seq` と、受け取った時刻 `time_ms`（エポックからのミリ秒）を付ける。
- バッファは最大 10,000 件、メッセージの合計 8 MiB で、超えると古いものから捨てる。捨てた項目の番号は欠ける。
- バッファはセッションが終わるまで残る。Adapter が切断しても、アプリが終了しても、読める（クラッシュの直前のログを読むため）。Adapter が再接続すると、新しい接続でも購読し、番号は続きから付ける。
- `Log.entryAdded` の行は `adapter.log` に記録しない（ログが多いと `adapter.log` の上限 16 MiB を埋め、要求と応答が記録されなくなるため）。購読の送信と、その応答またはエラーは記録する。
- `Log.subscribe` がエラーを返した場合は、その接続の購読は失敗とし、`supervisor.log` と `adapter.log` に記録する。

### 6.5 `Input.dispatchEvent`

```json
{"jsonrpc":"2.0","id":9,"method":"Input.dispatchEvent","params":{"events":[{"type":"pointer_down","x":250,"y":240,"button":"left"},{"type":"pointer_up","x":250,"y":240,"button":"left"}]}}
{"jsonrpc":"2.0","id":9,"result":{"frame":901,"events":2}}
```

| `type` | フィールド |
| --- | --- |
| `pointer_move` | `x`、`y` |
| `pointer_down`、`pointer_up` | `x`、`y`、`button`（`left`、`middle`、`right`） |
| `wheel` | `x`、`y`、`dx`、`dy`（ホイールの段数。`dy` が正なら下、`dx` が正なら右） |
| `key_down`、`key_up` | `key`（X の keysym の名前。例: `a`、`Return`、`Escape`、`Left`、`F5`、`Control_L`） |
| `text` | `text`（UTF-8 の文字列） |

- `x`、`y` はウィンドウの左上を原点とする画素の整数で、ウィンドウの外の値も渡せる。
- `events` は 1〜64 個のイベントの配列である。Adapter は、全部のイベントの形（`type`、その種類に必要なフィールドとその JSON の型、32 ビットの整数の範囲、`button` の名前）を検査してから、順にアプリのコールバックに渡す。知らないフィールドは無視する（Debug Protocol §3）。キー名の表、`dx` と `dy` の範囲、`text` の長さは CLI が検査する（§7.1）。形が誤っていれば何も渡さずに `-32602`（"'events' must be an array of 1 to 64 events"、"event <i>: ..."）。
- アプリのコールバックが、そのイベントを扱った（成功）か扱わなかったかを返す。扱わなかった場合、後のイベントは渡さずに `-32000`（"the application did not handle event <i> (<type>)"、`data` は `{"index": i}`）とする。それより前のイベントは渡し終えている。
- 結果は `{"frame": N, "events": K}`（K は渡したイベントの数。成功ならすべて）。`frame` はイベントを渡した `poll` のフレームである。
- イベントはアプリの入力処理にそのまま渡り、多くのアプリでは次のフレームの更新で反映される。エージェントは `dispatch` の後に `wait frames` を使う。

### 6.6 Adapter の実装要件の追加

Debug Protocol §9 の要件に、次を加える。

9. `Renderer.captureFrame` のファイルは、`params.path` に、既存のファイルやシンボリックリンクに書かない方法（`O_CREAT | O_EXCL | O_NOFOLLOW`、モード 0600、close-on-exec）で作る。失敗した場合は書きかけのファイルを消す。
10. ログは §6.4 の上限（キュー 1,000 件、1 回の `poll` で 256 件、未送信のデータが 1 MiB 以上なら送らない、メッセージ 65,536 バイト）を守り、ログのために接続を失わない。`Log.entryAdded` は `Log.subscribe` に応答した後だけ送る。
11. `Input.dispatchEvent` は、形を検査してからイベントを渡し、アプリが扱わなかったイベントを成功として報告しない。

## 7. supervisor と CLI

### 7.1 追加するコマンド

| コマンド | メソッド | 機能 |
| --- | --- | --- |
| `inspect frame [--output PATH]` | `Renderer.captureFrame` | アプリが描いたフレームを PNG に保存する |
| `inspect log [--since SEQ] [--level LEVEL] [--tail N]` | （supervisor のバッファ） | Adapter から届いたログを返す |
| `wait log [--match REGEX] [--since SEQ] [--level LEVEL]` | （supervisor のバッファ） | 条件に合うログが届くまで待つ |
| `dispatch EVENTS` | `Input.dispatchEvent` | イベントをアプリの入力処理に直接渡す |

- 引数:
  - `--output PATH` は `screenshot` と同じく CLI の作業ディレクトリに対して解決し、ディレクトリがなければ `usage` にする。
  - `--level` は `debug`、`info`、`warn`、`error` のいずれかで、その水準以上の項目だけを対象にする（既定 `debug`）。
  - `--since SEQ` は 0 以上の整数で、番号が SEQ より大きい項目だけを対象にする（既定 0）。
  - `--tail N` は 1〜10000（既定 50）である。
  - `--match` は Rust の `regex` の構文で、メッセージに部分一致する（`wait window --title` と同じく、構文の誤りは supervisor に接続する前に `usage` にする）。省略すると、どの項目にも一致する。
  - `EVENTS` は、イベントの JSON オブジェクト 1 つか、1〜64 個の配列である（§6.5）。
- `dispatch` の検査（`usage`、何も送らない）: JSON として読めない、`type` が §6.5 の 7 つ以外、フィールドの欠けや余計なフィールド、型の違い、`x` と `y` が 32 ビットの整数でない、`button` が 3 つ以外、`dx` と `dy` が -100〜100 の整数でないか両方 0、`key` が `scryport key` の単独のキー名として受け付けられない（修飾キーの別名 `ctrl` などは使えず、`Control_L` などの keysym の名前を使う）、`text` が空か 4096 バイトを超えるか NUL を含む。`key` は、その keysym の正規の名前（キー名の表の最初の名前。`enter` は `Return`）にしてから送る。
- 新しいコマンドはシナリオのステップでも使える（使えないコマンドの一覧は変えない）。ステップの `inspect frame --output` の相対パスは、`screenshot` と `inspect state`、`inspect tree` の `--output` と同じく、シナリオのアーティファクトのディレクトリに対して解決する（[phase3.md](./phase3.md) §6.6）。`wait log --match` の正規表現と `dispatch` の JSON は、読み込み時に検査する（[phase4.md](./phase4.md) §7.2 と同じく、Pointer は `/steps/<i>/run`）。

### 7.2 出力

`inspect frame`:

```json
{"ok":true,"session":"default","path":"/run/user/1000/scryport/default/shots/0003.png","width":640,"height":480,"frame":812}
```

`inspect log`:

```json
{"ok":true,"session":"default","entries":[{"seq":41,"frame":810,"time_ms":1796898503534,"level":"info","message":"selected box-1"}],"last_seq":41,"missed":0,"truncated":false,"subscribed":true}
```

- `entries` は、番号が `--since` より大きく、水準が `--level` 以上の項目のうち、新しいものから最大 `--tail` 件を、古い順に並べたものである。`truncated` は、条件に合う項目がそれより多かったことを示す。
- `last_seq` はバッファの最新の項目の番号（項目がなければ 0）で、次の `--since` に使う。
- `missed` は、番号が `--since` より大きいのに、バッファから捨てられていて返せなかった項目の数である（`--level` によらない）。
- 項目の `dropped` は、Adapter がその項目の直前に捨てた件数である（あれば）。
- `subscribed` は、現在の接続で購読しているか（`false` なら、以後の項目は届かない）を示す。

`wait log`:

```json
{"ok":true,"session":"default","entry":{"seq":42,"frame":815,"time_ms":1796898503601,"level":"info","message":"selected box-2"},"last_seq":42}
```

- 番号が `--since` より大きく、水準が `--level` 以上で、メッセージが `--match` に一致する最初の（最も古い）項目を返す。すでにバッファにあれば、すぐに返す。
- 期限までに来なければ `timeout`（4）。待っている間にアプリが終了すれば `app_exited`（5）、アプリが動いたまま Adapter が切断すれば `adapter_not_connected`（3）。切断は、アプリの終了より先に supervisor に届くことがあるので、`inspect` 系と同じく少し待ってアプリの終了を確かめてから区別する（Phase 2 §2.1 の切断の扱い）。どちらの場合も、すでに届いた項目は先に調べる。
- 取りこぼしなく待つには、操作の前に `inspect log` で `last_seq` を得て、操作の後に `wait log --since <last_seq>` を使う。

`dispatch`:

```json
{"ok":true,"session":"default","frame":901,"events":2}
```

### 7.3 supervisor のログのバッファ

| 項目 | 値 |
| --- | --- |
| 件数の上限 | 10,000 件 |
| メッセージの合計の上限 | 8 MiB（8,388,608 バイト） |
| あふれたとき | 古いものから捨てる。捨てた番号は欠け、読む側には `missed` で知らせる |
| 番号 | セッションごとに 1 から。再接続でも続きから |
| 寿命 | セッションの終了まで（Adapter の切断、アプリの終了の後も読める） |

- `inspect log` の判定の順序: セッション → ディスプレイの喪失（`display_lost`）→ このセッションで一度でも購読を送っていれば、バッファを返す（アプリや Adapter の状態によらない）→ 送っていなければ、アプリの状態（`app_not_running`）、Adapter の状態（`adapter_not_connected`、`version_mismatch`）、`Log.subscribe` の公開（`method_not_supported`）の順に、`inspect` と同じ誤りを返す。購読がエラーで失敗していれば `adapter_error`（`details` に JSON-RPC のエラー）。
- `wait log` も同じ判定で始め、バッファが使えるときだけ待つ。

### 7.4 エラー

| コマンド | 場面 | `error.code`（終了コード） |
| --- | --- | --- |
| すべて | 新しいメソッドを公開していない Adapter | `method_not_supported`（2） |
| `inspect frame` | Adapter の `-32000`（コールバックの失敗、大きさが範囲外、書き込みの失敗） | `adapter_error`（1） |
| `inspect frame` | 結果やファイルが §6.3 を満たさない | `adapter_error`（1）、`details.reason` は `invalid_frame` |
| `dispatch` | イベントの誤り（§7.1） | `usage`（2） |
| `dispatch` | アプリがイベントを扱わなかった（`-32000`） | `adapter_error`（1）、`details` は JSON-RPC のエラー（`data.index`） |
| `wait log` | 期限切れ | `timeout`（4） |
| `wait log` | 待っている間のアプリの終了 | `app_exited`（5） |
| `wait log` | 待っている間の Adapter の切断 | `adapter_not_connected`（3） |

新しいエラーコードはない（P5-D5）。

### 7.5 静的検査

Phase 1 §4.3 と [phase4.md](./phase4.md) §8.3 の規約を変えない。`clippy.toml` の例外は増やさない（`Command::spawn` を使うのは、既存の場所と、`#[expect]` を付けたテストだけである）。

### 7.6 互換性

- 既存のコマンドの出力と終了コードは、`--node` を付けたときの `node` の追加（§5.4）を除いて変わらない。`status` の出力の形も変わらない（`methods` に新しいメソッドが載るのは、アプリが提供したときだけである）。
- `PROTOCOL_VERSION` とパッケージの版を変えないので（P5-D3）、Phase 4 以前のバイナリで起動したセッションにも新しい CLI は接続できる。その古い supervisor は、`inspect_frame`、`inspect_log`、`wait_log`、`dispatch` を知らず `internal`（"unknown command"）を返し、`--node` だけの `click` などには `x` がないので `usage` を返す。誤った位置に入力することはない。新しいバイナリにしたら、セッションを起動し直す（`test` は常に自分で supervisor を起動するので、影響を受けない）。

## 8. Adapter の API

### 8.1 C（`adapters/c/scryport.h`）

```c
/* Debug Protocol 1, optional methods (doc/phase5.md §6) */
typedef struct scryport_frame scryport_frame; /* the frame of one captureFrame request */
typedef int (*scryport_capture_fn)(scryport_frame *frame, void *user); /* 0 = ok */

typedef enum scryport_event_type {
    SCRYPORT_EVENT_POINTER_MOVE = 1,
    SCRYPORT_EVENT_POINTER_DOWN = 2,
    SCRYPORT_EVENT_POINTER_UP = 3,
    SCRYPORT_EVENT_WHEEL = 4,
    SCRYPORT_EVENT_KEY_DOWN = 5,
    SCRYPORT_EVENT_KEY_UP = 6,
    SCRYPORT_EVENT_TEXT = 7
} scryport_event_type;

typedef struct scryport_event {
    scryport_event_type type;
    int32_t x, y;     /* pointer and wheel events: window pixels */
    int32_t button;   /* pointer_down, pointer_up: 1 left, 2 middle, 3 right; else 0 */
    int32_t dx, dy;   /* wheel: steps, dy > 0 is down, dx > 0 is right; else 0 */
    const char *key;  /* key_down, key_up: an X keysym name; else NULL */
    const char *text; /* text: UTF-8; else NULL */
} scryport_event;

typedef int (*scryport_dispatch_fn)(const scryport_event *event, void *user); /* 0 = handled */

typedef struct scryport_config {
    /* ... the six fields of Phase 4, unchanged ... */
    scryport_capture_fn capture;   /* NULL: Renderer.captureFrame is not offered */
    scryport_dispatch_fn dispatch; /* NULL: Input.dispatchEvent is not offered */
    int log;                       /* nonzero: Log.subscribe is offered and scryport_log() forwards */
} scryport_config;

int scryport_frame_rgba(scryport_frame *frame, int32_t width, int32_t height, ptrdiff_t stride,
                        const void *pixels);

#define SCRYPORT_LOG_DEBUG 0
#define SCRYPORT_LOG_INFO 1
#define SCRYPORT_LOG_WARN 2
#define SCRYPORT_LOG_ERROR 3
void scryport_log(int level, const char *message);
```

- 新しいフィールドは構造体の末尾に加える。0 で初期化した設定は、従来どおり 6 メソッドだけを提供する。古いヘッダでコンパイルしたオブジェクトと新しい `libscryport.a` を混ぜてはならない（構造体の大きさが変わる。Adapter はソースか、同じ版の静的ライブラリで組み込む）。
- `scryport_frame_rgba` は、`capture` のコールバックの中で 1 回だけ呼ぶ。`stride` は、ある行の先頭から下の行の先頭までのバイト数で、負でもよい（下から上に並ぶバッファでは、一番上の行の先頭と `-width*4` を渡す）。呼び出しの中でファイルを書き、成功なら 0、失敗（範囲外、2 回目の呼び出し、書き込みの失敗）なら -1 を返す。`pixels` は呼び出しの間だけ有効であればよい。コールバックが 0 を返しても、`scryport_frame_rgba` を呼ばなかったか失敗していれば、要求は失敗する。
- `scryport_event` の文字列はコールバックの間だけ有効である。
- `scryport_log` は、`init` の後、`poll` を呼ぶスレッドから、いつでも（コールバックの中からも）呼べる。`level` が 0〜3 以外なら `info` として扱う。`message` が `NULL` の場合、`config.log` が 0 の場合、Adapter が接続していない場合は何もしない。
- `-DSCRYPORT_ADAPTER=0` では、`scryport_frame_rgba` は -1 を返し、`scryport_log` は何もしない。
- 版は `0.1.0` のままである（P5-D3）。

### 8.2 Odin（`adapters/odin/scryport`）

```odin
Capture_Proc :: #type proc(f: ^Frame_Builder) -> bool // false: the request fails
Dispatch_Proc :: #type proc(e: Event) -> bool         // true: handled

Event_Type :: enum { Pointer_Move, Pointer_Down, Pointer_Up, Wheel, Key_Down, Key_Up, Text }
Mouse_Button :: enum { None, Left, Middle, Right }
Event :: struct {
	type:   Event_Type,
	x, y:   i32,
	button: Mouse_Button,
	dx, dy: i32,
	key:    string, // valid during the call
	text:   string, // valid during the call
}
Log_Level :: enum { Debug, Info, Warn, Error }

Config :: struct {
	// ... the fields of Phase 2, unchanged ...
	capture:  Capture_Proc,  // nil: Renderer.captureFrame is not offered
	dispatch: Dispatch_Proc, // nil: Input.dispatchEvent is not offered
	log:      bool,          // true: Log.subscribe is offered and `log` forwards
}

frame_rgba :: proc(f: ^Frame_Builder, width, height: i32, pixels: []u8, stride := 0) -> bool
log :: proc(level: Log_Level, message: string)
```

- 意味は C と同じである。`stride` の 0 は `width * 4` を意味する。`pixels` の長さが足りなければ `false`。
- `-define:SCRYPORT_ADAPTER=false` では、`frame_rgba` は `false` を返し、`log` は何もしない。

### 8.3 Rust（echo）

`fixtures/echo/src/adapter.rs` のテスト用の Adapter に同じ 3 つのメソッドを実装する。アプリ（echo）から画素、イベントの処理、ログを受け取る方法は、テスト用の Adapter の内部の都合で決めてよい（`AppView` の拡張など）。公開する条件は echo の `--adapter-ext`（§9.1）である。

## 9. 検証用アプリ

### 9.1 echo

| フラグ（`--adapter` が必要） | 意味 |
| --- | --- |
| `--adapter-ext` | `Renderer.captureFrame`、`Input.dispatchEvent`、`Log.subscribe` も公開する |
| `--adapter-odd-nodes` | シーンに、`--node` の失敗を試すノードを加える: `odd-nobounds`（`bounds` なし）、`odd-hidden`（`visible: false`）、`odd-empty`（幅 0）、`odd-offscreen`（画面の外）、`odd-float`（小数の `bounds`）、`odd-bad`（`x` が文字列） |
| `--adapter-log-burst N` | Adapter を作った直後（購読の前）に、ログを N 件渡す（`burst <i>`） |
| `--adapter-log-rate N` | 毎フレーム、ログを N 件渡す（`tick <frame> <i>`） |
| `--adapter-fault frame-short@N`、`frame-missing@N` | N 番目の `captureFrame` の要求（`captureFrame` の要求だけを数える）で、大きさの足りないファイルを書く、またはファイルを書かずに応答する |

- `--adapter-ext` の echo は、フレームとして、ウィンドウ 0 の背景とマーカーを、X に描いたものと同じ画素で作って渡す（`screenshot --window` と一致する）。
- `dispatch` で受けたイベントは、標準出力に `{"event":"dispatched","type":...}` の行として出し、`pointer_down` は X のボタンの押下と同じ扱い（マーカーの移動、ノードの判定、`node_click`）にする。すべての種類を扱う。
- ログとして、起動時に `echo started`、X のボタンの押下とキーの押下、`dispatch` のイベントをそれぞれ 1 件ずつ渡す。

### 9.2 C の検証用アプリ（`fixtures/c-adapter`）

`--ext` を付けると、次を公開する。付けなければ従来どおりである。

- `capture`: 自分のウィンドウを `XGetImage` で読み、RGBA8 にして `scryport_frame_rgba` で渡す（`screenshot --window` と一致する）。
- `dispatch`: `pointer_down`（左ボタン）は X のクリックと同じく `clicks` を数えて箱を選ぶ。`pointer_move`、`pointer_up` は扱う（何もしない）。`key_down` の `Escape` は選択を外す。それ以外（`text`、ほかのキー、`wheel`）は扱わない（エラーの経路を試すため）。
- `log`: 起動時に `started`、選択が変わるたびに `selected box-<i>` または `selection cleared` を渡す。

### 9.3 `fixtures/raylib-odin`

変えない（§3.2）。Odin Adapter を変えた後も、raylib の 3 つのスイート（`raylib_odin`、`raylib_adapter`、`raylib_visual`）が変更なしで合格することを、ローカルと `raylib-odin` ジョブで確かめる。

## 10. MCP

### 10.1 ツールの追加と変更

| ツール | CLI | 引数（→ CLI） | R |
| --- | --- | --- | --- |
| `dispatch` | `dispatch` | `events`（オブジェクトの配列、1 個以上、必須 → JSON の文字列にして `--` の後） | |
| `wait_log` | `wait log` | `match`（文字列）、`since`（0 以上の整数）、`level`（`"debug"`、`"info"`、`"warn"`、`"error"`） | R |
| `inspect_frame` | `inspect frame` | `output`（文字列）、`image`（真偽値、既定 `true`。MCP だけの引数） | |
| `inspect_log` | `inspect log` | `since`、`tail`（整数）、`level` | R |

- ツールの順序は `scryport --help` の順で、`type` の後に `dispatch`、`wait_frames` の後に `wait_log`、`inspect_metrics` の後に `inspect_frame`、`inspect_log` を置く。合計 30 個である。
- `move`、`click`: `node`（文字列 → `--node`）を加え、`x`、`y` を必須から外す。`x` と `y` の片方だけを渡すと、何も実行せずに `usage`（`details.argument` は欠けたほう）とする。位置引数は位置で CLI の引数列に変換するので、`y` だけが `x` として渡るのを防ぐためである。`scroll`: `node` を加える。説明に、`node` があれば `x`、`y`、`window`（`scroll` では `at`、`window`）を使わないことを書く。
- `inspect_frame` が成功し、`image` が `false` でなければ、`screenshot` と同じ規則（[phase4.md](./phase4.md) §5.7）で PNG を画像として添える。
- `dispatch` の `events` は、MCP の側では「オブジェクトの配列」であることだけを検査し、中身は CLI が検査する（P4 §5.6 と同じ分担）。
- `session` と `timeout_ms` は従来どおりすべてのツールにある。

### 10.2 説明

ツールと引数の説明は短い英文とし、`node` が Debug Adapter のシーンのノードの ID であること、`dispatch` が X を通らないこと（ポインタもフォーカスも動かさない）、`inspect_log` が `logs`（アプリの標準出力と標準エラー）とは別であることを書く。

### 10.3 サーバーの指示

`server/discover` と `initialize` の `instructions` は変えない。

### 10.4 `scryport mcp --help`

`--session` と `--timeout` は全体のフラグ（`global`）なので、`mcp` のヘルプにも表示されていた。`mcp` に付けると `usage` になる（[phase4.md](./phase4.md) §2.1 I-24）ので、`mcp` のヘルプ（`scryport mcp --help`、`scryport help mcp`）には表示しない。表示するのは `--verbose` と `--help` だけである。引数としては従来どおり受け取り、I-24 の `usage` にする。`scryport --help` とほかのコマンドのヘルプは変えない。実現の方法（clap の `help_template`、ビルド後の引数の `hide` など）は実装で決め、ヘルプの文字列を確かめる単体テストで確かめる。

### 10.5 取り消しと終了のテスト

- SIGKILL への切り替え: サーバーの猶予の時間を、定数 `KILL_GRACE`（20 秒）から、サーバーの値（本番は `KILL_GRACE`）にする。`src/mcp/mod.rs` の単体テストで、短い猶予（数百 ms）と、SIGTERM を無視する子プロセス（`SIG_IGN` にしてから `exec` した `sleep`）を使い、SIGTERM の後、猶予の間は子が生きていて、猶予の後に SIGKILL で終わることを確かめる。猶予を変える環境変数、フラグ、cargo の feature は加えない（`#[cfg(test)]` のテストの中だけで値を変える）。
- 標準出力の書き込みの失敗: 結合テストで、`scryport --verbose mcp` を起動し、実行中の呼び出し（一致しない `wait_window`）があるときに、テストが持つサーバーの標準出力の読み口を閉じてから `ping` を送る。サーバーは応答を書けずに終了の処理に入り、実行中の子プロセスを止めて、終了コード 0 で終わる。標準エラーに `mcp: cannot write to stdout` が出る。

## 11. CI

- ワークフロー（`.github/workflows/ci.yml`）とコンテナのスクリプトは変えない。
- 必須ジョブ `test` では、`nix flake check` が新しい `checks.odin-adapter`（Odin Adapter の単体テスト）と従来の `checks.c-adapter`（新しい API の単体テストを含む `make check`）を実行し、`cargo test --workspace` が Phase 5 の結合テストを実行する。
- 必須ジョブ `container` では、Phase 5 の結合テストも ubuntu のコンテナで実行される。
- `raylib-odin` ジョブは変えない。実際の結果はログで確かめる。

## 12. セキュリティ

- `Renderer.captureFrame` のファイルは 0700 のセッションディレクトリの中に作り、Adapter は既存のファイルやシンボリックリンクに書かない（§6.6）。supervisor はシンボリックリンクを読まず、大きさを確かめてから読む。画素数の上限で、supervisor のメモリの使用を抑える。
- `Input.dispatchEvent` は、アプリの状態を入力の経路で変える。Debug Adapter を組み込んだアプリを起動できる利用者は、すでに XTEST で同じことができるので、権限は増えない。アプリは、本番ビルドでは Adapter を外すか、`dispatch` を渡さない。
- ログ、フレームの画像は、`inspect` の結果と同じく、セッションを使える利用者と MCP のクライアント（モデル）に渡る。機密情報を出さないのはアプリの責務である。
- supervisor はログのバッファの件数とバイト数を制限し、Adapter のデータで supervisor のメモリが際限なく増えないようにする。

## 13. 受け入れ基準

| # | 基準 | 確認方法 |
| --- | --- | --- |
| P5-A1 | `move`、`click`、`scroll` の `--node` が、echo（`--adapter-nodes`）と C の検証用アプリで、ノードの `screen_bounds` の中心に入力する（echo の `node_click` と座標、C の検証用アプリの `selected`）。出力に `node` が付く。シナリオのステップと MCP のツールでも同じ指定が使える | 結合テスト（必須ジョブ） |
| P5-A2 | §5.3 の失敗が、その表のエラーコードと終了コードになり、何も入力しない（echo の `--adapter-odd-nodes`、Adapter のない echo、6 メソッドで `Scene.getNode` を隠した echo、存在しないノード）。位置の計算と各分岐は単体テストでも確かめる。`--node` と座標などの組み合わせは `usage` になる | 単体テスト、結合テスト |
| P5-A3 | `inspect frame` が、echo（`--adapter-ext`）と C の検証用アプリ（`--ext`）で、`screenshot --window` と画素が一致する PNG を書き、`frame`、`width`、`height` を返す。不正なファイル（`frame-short`、`frame-missing`）は `adapter_error`（`invalid_frame`）になり、生のファイルが残らない。各 Adapter の単体テストで、大きさの上限とファイルの作り方（既存のファイルに書かない）を確かめる | 結合テスト、単体テスト |
| P5-A4 | `inspect log` が、Adapter が渡したログを番号付きで返し、`--since`、`--level`、`--tail`、`truncated`、`last_seq` が §7.2 のとおりに働く。購読の前のログも届く。バッファからあふれた分は `missed`、Adapter で捨てた分は `dropped` で分かる。アプリの終了後も読める。`Log.entryAdded` が `adapter.log` に記録されない | 結合テスト（echo の `--adapter-log-burst`、`--adapter-log-rate`）、単体テスト |
| P5-A5 | `wait log` が、条件に合う項目で返り、すでに届いた項目にも一致し、期限切れで `timeout`、アプリの終了で `app_exited` になる | 結合テスト |
| P5-A6 | `dispatch` のイベントが、X を通らずにアプリに届く（echo の `dispatched` の行、X のボタンのイベントがないこと、C の検証用アプリの選択）。誤ったイベントは何も送らずに `usage` になり、アプリが扱わなかったイベントは `adapter_error`（`data.index`）になる | 結合テスト、単体テスト |
| P5-A7 | 新しいメソッドを公開しない Adapter（`--adapter-ext` のない echo、`--ext` のない C の検証用アプリ）で、`inspect frame`、`inspect log`、`wait log`、`dispatch` が `method_not_supported`（終了コード 2）になる。echo の `notify` の異常系の通知は従来どおり無視される | 結合テスト |
| P5-A8 | C の Adapter が、新しい API を含めて C11（`-Wall -Wextra -Wpedantic -Werror`）でコンパイルでき、C++17 から使え、C の単体テスト（captureFrame、Log、dispatchEvent を含む）に合格し、ASan と UBSan で報告がない。無効化したビルドの新しい関数が §8.1 のとおりに振る舞う | `make check`、`nix flake check` |
| P5-A9 | Odin Adapter の単体テスト（新しいメソッドを含む）が `nix flake check` の `checks.odin-adapter` で合格する。Adapter を無効にしたビルド（`raylib-odin-noadapter`）がビルドでき、raylib の 3 つのスイートが変更なしで合格する | `nix flake check`、ローカルと `raylib-odin` ジョブ |
| P5-A10 | `tools/list` が 30 個のツールを §10.1 の順で返し、CLI の末端のコマンドと 1 対 1 に対応する。新しいツールと `node` の変換が CLI の引数解析で期待するコマンドになる。`inspect_frame` の結果に PNG が画像として付く | 単体テスト、結合テスト |
| P5-A11 | `scryport mcp --help` に `--session` と `--timeout` が出ず、`--verbose` が出る。SIGKILL への切り替えと、標準出力の書き込みの失敗による終了が、§10.5 のテストで確かめられる | 単体テスト、結合テスト |
| P5-A12 | Phase 1〜4 のテストは、`tests/mcp.rs` のツールの一覧と数の変更を除いて、変更なしで合格する。既存のコマンドの出力と終了コードは、§7.6 のとおり変わらない。`Cargo.lock` は変わらない | 結合テスト、`git diff` |
| P5-A13 | CI の必須ジョブ（`test` と `container`）で Phase 5 の結合テストと `checks.odin-adapter`、`checks.c-adapter` が合格する。`raylib-odin` ジョブの実際の結果をログで確かめて記録する | CI |
| P5-A14 | 実際の MCP クライアント（Claude Code）を、トークンを使わずに `scryport mcp` に接続し、クライアントが送った `tools/list` への応答（サーバーの標準出力の記録）に、新しいツールを含む 30 個のツールがある | 実クライアントでの接続確認 |
| P5-A15 | 実際の MCP クライアント（`claude -p`、sonnet）のエージェントが、手順書を読まずにツールの説明だけを頼りに、C の検証用アプリ（`--ext`）で、ラベルで指定した箱をノードを指定して選択し、アプリの状態とアプリのログで確かめられる。ツールの呼び出しの回数、トークン、所要時間、困ったことを記録する | 実際のエージェントで試行 |

### 13.1 ローカルでの確認の結果

（M7 の後の仕上げで記入する。）

### 13.2 CI の結果と試行の記録

（PR の CI の後に記入する。）

## 14. 実装順序

### M1 — Phase 4 の残課題

- `scryport mcp --help`、SIGKILL への切り替えの単体テスト、標準出力の書き込みの失敗の結合テスト
- テスト: P5-A11

### M2 — ノードを指定した入力

- `move`、`click`、`scroll` の `--node`、supervisor の位置の計算、MCP の `node`、echo の `--adapter-odd-nodes`
- テスト: P5-A1、P5-A2

### M3 — `Renderer.captureFrame` と `Input.dispatchEvent`

- supervisor、`inspect frame`、`dispatch`、MCP の 2 つのツール、echo の `--adapter-ext`（2 つのメソッド）
- テスト: P5-A3、P5-A6、P5-A7 の一部、P5-A10 の一部

### M4 — `Log.subscribe`

- supervisor の購読とバッファ、`inspect log`、`wait log`、MCP の 2 つのツール、echo のログ
- テスト: P5-A4、P5-A5、P5-A7、P5-A10

### M5 — C の Adapter

- `adapters/c` の新しい API、C の単体テスト、C++ と無効化したビルドの確認
- テスト: P5-A8

### M6 — C の検証用アプリ

- `fixtures/c-adapter` の `--ext` と結合テスト
- テスト: P5-A1、P5-A3、P5-A6 の C の部分

### M7 — Odin Adapter

- `adapters/odin` の新しい API、単体テスト、`checks.odin-adapter`
- テスト: P5-A9

### M8 — 仕上げ

- 最終レビューの修正
- `debug-protocol.md`、`agent-guide.md`、`mcp.md`、`c-adapter.md`、`odin-adapter.md`、`phase2.md` と `phase4.md` への注記、本書の §2.1 と §13.1
- P5-A13（CI）、P5-A14（接続の確認）、P5-A15（エージェントの試行）

## 15. 未決事項

| 項目 | 決める時期 |
| --- | --- |
| アプリ独自メソッドの呼び出し | 利用者の要望があれば、名前の空間と、エージェントが呼べるメソッドを知る方法とあわせて検討する（§3.2） |
| `Window.getBounds` | Wayland など、外からウィンドウの位置が得られない環境を扱うとき（§3.2） |
| `drag --node` | ノードからノードへのドラッグの要望があれば検討する（§3.2） |
| ログのファイルへの保存と `test` のアーティファクトへの書き出し | 利用者の要望があれば検討する（§3.2） |
| ログ以外のイベント | 要望があれば検討する |
| raylib の検証用アプリでの新しいメソッド | 描いたフレームを読む方法（描画先のテクスチャなど）を決めてから検討する（§3.2） |
