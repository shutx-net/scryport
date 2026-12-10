# scryport Phase 4 — Extension 仕様

> Status: Draft
>
> [init-plan.md](./init-plan.md) の Phase 4（Extension）のうち、MCP サーバー、C ABI の Debug Adapter、Phase 3 の積み残しの解消を実装可能な粒度まで具体化する。Wayland と他の OS は扱わない（P4-D1）。
> [phase1.md](./phase1.md)、[phase2.md](./phase2.md)、[phase3.md](./phase3.md) の仕様と規約（出力形式、終了コード、期限、後始末、静的検査）を前提とし、本書で変更しない事項はそれらに従う。既存の仕様を変えるのは、`test` の中断の扱いとエラーコード `interrupted` の追加（§7.1、§8.2）、シナリオの読み込み時の検査（§7.2）、アーティファクトの保護（§7.3）、起動のパニック時のセッションの所有（§7.4）、`mcp` の標準出力の例外（§5.2、§8.3）だけである。
> 決定事項と受け入れ基準の番号は、Phase 1〜3 と区別するため `P4-` を付ける。

## 1. 到達目標

1. MCP クライアントを持つ AI エージェントが、シェルを使わずに、MCP のツールとして CLI と同じ操作（起動、画面取得、入力、待機、検査、画像の比較、シナリオの実行、停止）を行える。ツールの結果は、対応する CLI のコマンドが出力する JSON と同じである。
2. C、C++、および C の関数を呼べる言語（Zig、Rust など）で書いたアプリが、C のヘッダとライブラリで Debug Adapter を組み込み、Phase 2 の `inspect` と `wait frames` を使える。
3. Phase 3 で残した `test` の問題（中断したときの後始末、読み込み時に検査していない引数、アーティファクトの保護の抜け、起動のパニック時のセッションの所有、テストの時間の余裕）を解消する。

あわせて次を満たすこと。

- CLI は主要なインターフェースのままである（init-plan §3「CLI-first」）。MCP サーバーは CLI のコマンドを実行するだけで、CLI にない機能を加えない。
- Debug Protocol は版 1 のまま変えない。Odin Adapter は変えない。
- 既存のコマンドの出力と終了コードは、§7 と §8 で定めるものを除いて変えない。Phase 1〜3 のテストファイルは、§7.5 で挙げる変更を除いて変えない。

## 2. 決定事項

| # | 項目 | 決定 |
| --- | --- | --- |
| P4-D1 | 範囲 | MCP サーバー（§5）、C ABI の Debug Adapter と C の検証用アプリ（§6）、Phase 3 の積み残し（§7）に限る。Wayland、Windows、macOS は扱わない（利用者の決定）。Phase 3 で後回しにした機能（操作の記録、`click --node`、`Renderer.captureFrame`、`Input.dispatchEvent`、`Log.subscribe`）は、上の 3 つのどれにも必要でないので扱わない（§3.2） |
| P4-D2 | 依存 | crates.io の crate を加えない。MCP の JSON-RPC は既存の `serde_json` で扱い、スクリーンショットの画像を MCP で返すための base64 の符号化は自前で書く（RFC 4648 の標準の符号化だけで 30 行ほどであり、テストベクタで確かめられるため）。シグナルは既存の `signal-hook` で扱う。`Cargo.lock` に加わるのは、新しい workspace メンバー `scryport-c-fixture`（§6.6、外部の依存なし）の項目だけである。C の検証用アプリが使う libX11 は、これまで開発シェルに推移的に入っていただけなので、`flake.nix` の開発シェルに明示する |
| P4-D3 | MCP の位置付け | MCP サーバーは CLI の上の薄い層とする。ツール 1 つが CLI のコマンド 1 つに対応し、ツールの呼び出しはそのコマンドを実行する。CLI にない操作、引数、既定値は加えない。例外は、`screenshot` の結果に CLI が書いた PNG を画像として添えることだけである（§5.7。新しい情報ではなく、エージェントがファイルを読む手間を省くだけである） |
| P4-D4 | MCP の版 | 現行の版 2026-07-28 を実装する。初期化の手順を使う旧版（2025-11-25、2025-06-18、2025-03-26、2024-11-05）のクライアントにも `initialize` で応じる（新旧両対応、MCP の versioning の「dual-era」）。2026-07-28 は状態を持たない形に変わり、`initialize` を廃止したので、旧版しか話さないクライアントは新しい版だけのサーバーを使えず、版を上げる手段もない。両方に応じれば、どちらのクライアントでも動く。ツールの定義と結果の形は版によらず同じである（§5.3） |
| P4-D5 | MCP の実行方式 | `tools/call` ごとに、同じ実行ファイルを CLI として子プロセスで起動し、その stdout の JSON を結果にする。CLI の引数解析、検証、期限、エラー、終了コードがそのまま使われるので、CLI と同じ振る舞いになる（P4-D3）。取り消しは子プロセスへのシグナルで行え、待機中の呼び出しも止められる。パニックや異常終了がサーバーに及ばず、同時に複数の呼び出しを実行できる。子プロセスの起動にかかる数 ms は、操作の時間に比べて小さい |
| P4-D6 | ツールの構成 | CLI の末端のコマンドごとに 1 つのツールとする（26 個。`wait` と `inspect` は種類ごとに分け、`wait_window`、`inspect_tree` のように名付ける）。引数は CLI のフラグと位置引数を JSON の名前付きの値にしたもので、名前はフラグの名前を snake_case にしたものである。1 つのツールに複数のコマンドをまとめると、引数の型がコマンドによって変わり、スキーマで表しにくい。引数を文字列の配列で受ける汎用のツール 1 つにすると、スキーマによる案内がなくなる |
| P4-D7 | セッションの指定 | ツールの引数 `session` で毎回指定する（CLI の `--session`）。省略すると、CLI と同じく、サーバーの環境変数 `SCRYPORT_SESSION`、なければ `default` を使う。サーバーは呼び出しの間で状態を持たない（MCP 2026-07-28 の「状態を持たない」原則と同じで、セッション名が呼び出しをまたぐ明示的な識別子になる） |
| P4-D8 | 結果とエラー | ツールの結果の本文は CLI の stdout の 1 行そのもの（テキスト）と、その JSON（`structuredContent`）である。`isError` は `ok` の否定とする。終了コードは結果に加えない。終了コードは `error.code` から一意に決まる（Phase 1 §7.2、Phase 2 §7.3、Phase 3 §7.4、§8.2）ので、エージェントは `error.code` で分岐すればよい。ツールの引数の誤りも、CLI の `usage` と同じ形の結果（`isError: true`）で返し、エージェントが直して呼び直せるようにする。JSON-RPC のエラーは、ツール名の誤りなど要求そのものの誤りにだけ使う |
| P4-D9 | C ABI の Adapter | C11 と POSIX で書いたヘッダ `scryport.h` とソース `scryport.c` とする。アプリは 2 つのファイルを自分のビルドに加えるか、静的ライブラリ `libscryport.a` にリンクする。C にはリフレクションがないので、状態、`props`、メトリクスは、Adapter が提供する JSON の書き出し API（§6.4）でアプリが書く。Debug Protocol 版 1 の 6 メソッドをすべて実装し、名前は `scryport-c`、版は `0.1.0` とする。Odin Adapter は C ABI の上に作り直さず、そのまま残す（`json.marshal` と型情報で状態を自動的に JSON にする利点を失うため）。Zig、Rust などの言語別のパッケージは作らない（C の関数として呼べる） |
| P4-D10 | C の検証用アプリ | C と Xlib（コアの描画だけ、フォントなし）で書いた小さなアプリ `fixtures/c-adapter` を加える。Cargo の workspace メンバーにし、ビルドスクリプトが C のソースを C コンパイラでコンパイルして、`#![no_main]` の Rust のバイナリにリンクする（C の `main` がそのままプログラムの入口になる）。こうすると、`cargo build --workspace` と `cargo test --workspace` だけで、必須ジョブ（`test` と `container`）でも echo と同じようにビルドと結合テストができる。コンテナでは、ホストでビルドした実行ファイルが `/nix/store` の libX11 を RUNPATH で見つける（計画時に ubuntu:24.04 のコンテナで確認した） |
| P4-D11 | `test` の中断 | `test` は SIGINT、SIGTERM、SIGHUP を受けると、実行中のセッションを停止し、結果を出力してから、受け取ったシグナルで終了する（§7.1）。Phase 3 の I-27 で文書だけにした対応である。MCP サーバーが `test` の呼び出しを取り消すとき（SIGTERM）にも、セッションを残さない |
| P4-D12 | 内部プロトコルと版 | CLI ↔ supervisor の `PROTOCOL_VERSION` は 1、パッケージの版は 0.1.0 のまま変えない（supervisor は CLI と版が一致することを求める。Phase 1 §4）。supervisor は変更しない。Debug Protocol も版 1 のまま変えない |
| P4-D13 | 文書 | MCP の設定とツールの対応は英語の `doc/mcp.md` に、C の Adapter の組み込み手順は英語の `doc/c-adapter.md` に書く（`odin-adapter.md` と同じ構成）。`agent-guide.md` には MCP の節を短く加え、`test` の中断の説明を改める。`debug-protocol.md` は変えない |

### 2.1 実装中に確定した事項

（実装の後に記入する）

## 3. スコープ

### 3.1 含むもの

- `scryport mcp`: stdio で動く MCP サーバー（版 2026-07-28 と旧版の `initialize`）、CLI の各コマンドに対応する 26 個のツール、取り消し、終了の処理
- C ABI の Debug Adapter（`adapters/c/`: ヘッダ、ソース、静的ライブラリ、C の単体テスト、C++ からの利用の確認）と、Nix のパッケージと検査
- C と Xlib の検証用アプリ（`fixtures/c-adapter`）と、それを使う結合テスト（必須ジョブ）
- `test` の中断の後始末とエラーコード `interrupted`、シナリオの読み込み時の検査の追加、アーティファクトの保護の拡張、起動のパニック時のセッションの所有、テストの時間の余裕
- 文書: `doc/mcp.md`、`doc/c-adapter.md`、`agent-guide.md` と `visual-testing.md` の更新

### 3.2 含まないもの

| 項目 | 理由 |
| --- | --- |
| Wayland、Windows、macOS | 利用者の決定（P4-D1） |
| 操作の記録（対話的な操作からシナリオを作る機能） | MCP、C の Adapter、積み残しのどれにも要らない。P3-A9 では、エージェントは手順書だけでシナリオを書けた |
| `click --node`、`Renderer.captureFrame`、`Input.dispatchEvent`、`Log.subscribe`、アプリ独自メソッド | Debug Protocol を変えない（P4-D12）。C の Adapter は版 1 のメソッドだけを実装する。必要性は Phase 2 §13、Phase 3 §3.2 のまま |
| MCP の resources、prompts、logging（2026-07-28 で非推奨）、progress、subscriptions、tasks 拡張、補完、Streamable HTTP | ツールだけで CLI の機能をすべて公開できる。サーバーの診断は stderr に出す（MCP が stdio で勧める方法） |
| MCP のツールの `outputSchema` | 結果は CLI の JSON で、形はコマンドとエラーで変わり、`agent-guide.md` が説明している |
| Zig、Rust などの言語別の Adapter のパッケージ | C の関数として呼べる（P4-D9）。CI で確かめるのは C と C++ からの利用である |
| C の Adapter のスレッド安全性、複数のインスタンス | Odin Adapter と同じく、1 つのスレッドから `poll` を呼ぶ前提とする（Phase 2 P2-D5） |
| `launch` などの `test` 以外のコマンドでのシグナルの処理 | 従来どおり、シグナルで直ちに終了する。`launch` が途中で終了した場合は、起動中のセッションが残りうる（§5.9、§7.1） |
| aarch64 での CI | Phase 3 と同じく、CI に aarch64 のジョブはない |

## 4. アーキテクチャ

```mermaid
flowchart LR
    Client[MCP client / AI agent] -->|JSON-RPC / stdio| MCP[scryport mcp]
    MCP -->|exec: 1 call = 1 process| CLI[scryport CLI]
    Agent[AI agent / CI] -->|exec| CLI
    CLI -->|JSON / ctl.sock| Sup[supervisor]
    Sup -->|X11| Xvfb
    Sup <-->|JSON-RPC / debug.sock| Adapter[Debug Adapter: Odin or C]
    Adapter --- App[Target App]
    App -->|X11 / GLX| Xvfb
```

- `scryport mcp` は、stdin から JSON-RPC のメッセージを読み、`tools/call` ごとに `scryport` の子プロセスを起動して、その結果を stdout に返す。サーバーはセッションも状態も持たない。
- C の Adapter は、Odin Adapter と同じく、アプリのメインループから毎フレーム呼ばれる `scryport_poll` の中で、要求の読み取り、処理、応答を行う。supervisor から見ると、Odin Adapter と区別がない。
- supervisor は変えない。`test` の変更は CLI のプロセスの中で閉じる。

### 4.1 リポジトリ構成の追加

```
src/mcp/mod.rs              scryport mcp: stdio の読み書き、版の扱い、要求の振り分け、子プロセス、取り消し
src/mcp/tools.rs            ツールの一覧、引数の検査、CLI の引数列への変換、結果の組み立て
src/mcp/base64.rs           画像の base64 符号化
adapters/c/scryport.h       C ABI の Adapter の公開 API
adapters/c/scryport.c       実装（C11、POSIX）
adapters/c/scryport_test.c  C の単体テスト（偽の supervisor としてソケットで要求を送る）
adapters/c/scryport_cxx_test.cpp  C++ からのコンパイルとリンクの確認
adapters/c/Makefile         libscryport.a と検査（make check）
fixtures/c-adapter/         C と Xlib の検証用アプリ（Cargo の workspace メンバー、build.rs が C をコンパイルする）
tests/p4_support/           Phase 4 のエラーコードと MCP のクライアントの結合テストの補助
tests/mcp.rs                MCP サーバーの結合テスト
tests/c_adapter.rs          C の Adapter と検証用アプリの結合テスト
tests/scenario_safety.rs    `test` の中断、読み込み時の検査、アーティファクトの保護の結合テスト
doc/mcp.md                  MCP の設定とツール（英語）
doc/c-adapter.md            C の Adapter の組み込み手順（英語）
```

## 5. MCP サーバー

### 5.1 起動と転送

- `scryport mcp` で起動する。MCP の stdio の転送を使う。クライアントがこのコマンドを子プロセスとして起動し、stdin と stdout でメッセージをやり取りする。
- 1 メッセージは、改行で終わる 1 行の UTF-8 の JSON とする。空行は無視する。16 MiB を超える行は、読み捨てて `-32600`（`id` は `null`）を返す。
- `--verbose` を付けると、診断（受け取った要求のメソッドと `id` と版、実行した子プロセスの引数列、終了の状態と所要時間、取り消し、終了）を stderr に 1 行ずつ出す。付けなければ stderr には何も出さない（Phase 1 §7.1）。
- `--session` と `--timeout` は `mcp` には使えない。指定した場合は、サーバーを始めずに、通常のコマンドと同じく `usage` の JSON を 1 行出して終了する（終了コード 2）。セッションと期限は、ツールの引数で呼び出しごとに指定する（§5.5）。
- 子プロセスの作業ディレクトリと環境変数は、サーバーのものを引き継ぐ。ツールの引数の相対パスは、CLI と同じく、サーバーの作業ディレクトリに対して解決される。

### 5.2 標準出力と標準エラー

- stdout には MCP のメッセージ（JSON-RPC の応答）だけを出す。Phase 1 §7.1 の「stdout には JSON オブジェクトを 1 つだけ出力する」は、`mcp` には当てはまらない（§8.3）。ただし、§5.1 の誤りでサーバーを始めなかった場合は、通常のコマンドと同じく JSON を 1 行出す。
- stdout への書き込みは 1 つの関数に限り、1 メッセージを 1 回で書いてフラッシュする。書き込みに失敗した場合（クライアントが読み口を閉じた場合など）は、stdin の終わりと同じく終了の処理（§5.9）に入る。
- サーバーはクライアントに要求も通知も送らない（`notifications/message`、`notifications/progress` を含む）。

### 5.3 プロトコルの版

| 版 | 扱い |
| --- | --- |
| 2026-07-28 | 各要求の `params._meta` に `io.modelcontextprotocol/protocolVersion` と `io.modelcontextprotocol/clientCapabilities` が必要である。どちらかがない要求は `-32602` で拒否する。状態を持たずに 1 要求ずつ処理する |
| 2025-11-25、2025-06-18、2025-03-26、2024-11-05 | `initialize` で応じる。要求された版がこの 4 つのいずれかならその版を、そうでなければ 2025-11-25 を応答の `protocolVersion` にする。`initialize` の後は、`_meta` に版のない要求をこの版として処理する（プロセスの中で最後の `initialize` の版を使う） |

- `_meta` の `io.modelcontextprotocol/protocolVersion` に上の 5 つ以外の版があれば、`-32022`（`data.supported` に 5 つの版を新しい順に、`data.requested` に要求された版）で拒否する。上の 5 つのいずれかなら、`initialize` の有無によらず、その要求をその版として処理する。
- `_meta` に版がなく、まだ `initialize` を受けていない要求（`initialize` と `ping` を除く）は、`-32602` で拒否する。メッセージで、`_meta` の版か `initialize` が必要なことを示す。
- 版 2026-07-28 の要求への結果には、`resultType: "complete"` と、`_meta` の `io.modelcontextprotocol/serverInfo`（`{"name":"scryport","version":"<パッケージの版>"}`）を付ける。`server/discover` と `tools/list` の結果には、さらに `ttlMs: 3600000` と `cacheScope: "public"` を付ける（ツールの一覧はバイナリが同じ間は変わらない）。旧版の要求への結果には、これらを付けない。
- ツールの定義（§5.5）と `tools/call` の結果（§5.7）の形は、版によらず同じである。`title`、`annotations`、`structuredContent` は古い版にないフィールドだが、受け手は未知のフィールドを無視する（JSON-RPC と MCP の各版の結果はフィールドの追加を許す）。

### 5.4 メソッド

| メソッド | 動作 |
| --- | --- |
| `server/discover` | `{supportedVersions, capabilities: {"tools": {}}, instructions}` を返す。`supportedVersions` は §5.3 の 5 つの版（新しい順） |
| `initialize` | `{protocolVersion, capabilities: {"tools": {}}, serverInfo: {"name":"scryport","version":...}, instructions}` を返す（§5.3） |
| `ping` | `{}` を返す（旧版の機能。版を問わず、いつでも応じる） |
| `tools/list` | `{tools: [...]}` を返す。§5.5 の順に、常に同じ 26 個のツールを 1 ページで返す。`cursor` が `null` でも省略でもなければ `-32602` |
| `tools/call` | §5.6〜§5.9 |
| `notifications/initialized` | 何もしない |
| `notifications/cancelled` | §5.9 |

- 上にない要求は `-32601`、上にない通知は無視する。`logging/setLevel`、`resources/list`、`prompts/list` なども `-32601` である（`logging`、`resources`、`prompts` の能力を宣言しない）。
- `instructions` は次の英文とする。"scryport runs Linux X11 GUI applications on a private Xvfb display and lets you drive and inspect them. Each tool runs the scryport CLI command of the same name (wait_* and inspect_* are `wait <kind>` and `inspect <kind>`) and returns its JSON: ok:true on success, otherwise ok:false with error.code to branch on. Start with launch and finish with stop. Pass `session` to work with several applications at once. Relative paths are resolved against the server's working directory."
- JSON-RPC の誤り: 解析できない行は `-32700`（`id` は `null`）。オブジェクトでない行（バッチの配列を含む）、`jsonrpc` が `"2.0"` でない、`method` が文字列でない、`id` が文字列でも整数でもない要求は `-32600`（`id` が読めればその `id`、読めなければ `null`）。`method` がなく `result` か `error` を持つメッセージ（クライアントからの応答）は無視する（サーバーは要求を送らない）。実行中の `tools/call` と同じ `id` の `tools/call` は `-32600` で拒否する。

### 5.5 ツール

すべてのツールの `inputSchema` は `{"type":"object","properties":{...},"required":[...],"additionalProperties":false}` の形とし、各プロパティに型と 1 行の説明を付ける。`annotations` には `readOnlyHint` と `openWorldHint: false` を付ける。`readOnlyHint` は、ファイルもアプリの状態も変えないツール（表の R）だけ `true` とする。

共通の引数: `session`（文字列 → `--session`）は `sessions`、`compare`、`version` 以外のすべてのツールにある。`timeout_ms`（0 以上の整数 → `--timeout`）はすべてのツールにある。省略すれば CLI の既定値になる。

| ツール | CLI | 引数（→ CLI） | R |
| --- | --- | --- | --- |
| `launch` | `launch` | `command`（文字列の配列、1 個以上、必須 → `--` の後）、`width`、`height`（整数）、`env`（"KEY=VALUE" の文字列の配列 → `--env` を繰り返す）、`cwd`（文字列）、`no_wait`、`replace`（真偽値）、`idle_timeout`（整数、秒） | |
| `status` | `status` | — | R |
| `sessions` | `sessions` | — | R |
| `stop` | `stop` | `all`（真偽値） | |
| `logs` | `logs` | `stream`（`"stdout"` か `"stderr"`）、`tail`（整数） | R |
| `windows` | `windows` | — | R |
| `resize` | `resize` | `width`、`height`（整数、必須）、`window`（文字列） | |
| `screenshot` | `screenshot` | `output`、`window`（文字列）、`image`（真偽値、既定 `true`。MCP だけの引数で、CLI には渡さない。§5.7） | |
| `move` | `move` | `x`、`y`（整数、必須）、`window` | |
| `click` | `click` | `x`、`y`（整数、必須）、`button`（`"left"`、`"middle"`、`"right"`）、`count`、`hold_ms`（整数）、`window` | |
| `drag` | `drag` | `x1`、`y1`、`x2`、`y2`（整数、必須）、`button`、`duration_ms`（整数）、`window` | |
| `scroll` | `scroll` | `direction`（`"up"`、`"down"`、`"left"`、`"right"`、必須）、`count`（整数）、`at`（`{x, y}` → `--at X,Y`）、`window` | |
| `key` | `key` | `combo`（文字列、必須）、`hold_ms`（整数） | |
| `type` | `type` | `text`（文字列、必須） | |
| `wait_window` | `wait window` | `title`（文字列、正規表現） | R |
| `wait_stable` | `wait stable` | `quiet_ms`（整数）、`window`、`mask`（`{x, y, width, height}` の配列 → `--mask X,Y,W,H` を繰り返す） | R |
| `wait_exit` | `wait exit` | — | R |
| `wait_adapter` | `wait adapter` | — | R |
| `wait_frames` | `wait frames` | `count`（整数） | R |
| `inspect_state` | `inspect state` | `pointer`、`output`（文字列） | |
| `inspect_tree` | `inspect tree` | `root`、`type`、`label`、`output`（文字列）、`depth`、`limit`（整数） | |
| `inspect_node` | `inspect node` | `id`（文字列、必須） | R |
| `inspect_metrics` | `inspect metrics` | — | R |
| `compare` | `compare` | `expected`、`actual`（文字列、必須）、`threshold`、`max_diff_pixels`（整数）、`mask`（矩形の配列）、`diff`（文字列） | |
| `test` | `test` | `scenarios`（文字列の配列、1 個以上、必須）、`artifacts`、`baselines`（文字列）、`update_baselines`（真偽値） | |
| `version` | `version` | — | R |

- ツールの順序はこの表のとおりで、`scryport --help` のコマンドの順と同じである。
- 内部コマンド `__supervisor` と `mcp` 自身にはツールを作らない。それ以外のすべての末端のコマンドにちょうど 1 つのツールがあることを、clap のコマンド定義を列挙する単体テストで確かめる（CLI にコマンドを加えたときにツールの追加を忘れないため）。
- `title` と `description` は短い英文とし、`description` には対応する CLI のコマンドを書く。引数の範囲（`width` が 1 以上など）は `description` と JSON Schema の `minimum` で示す。範囲の検査は CLI が行う（§5.6）。

### 5.6 引数から CLI の引数列への変換

1. 引数を検査する。`arguments` を省略した場合は空のオブジェクトとする。表にない引数、必須の引数の欠け、型の違い（整数でない数、真偽値の代わりの文字列など）、NUL 文字を含む文字列、`at` と矩形のキーの過不足は、何も実行せずに `usage` の結果（`isError: true`、§5.7）とする。`details` は `{"argument": "<名前>"}` である。整数は、小数部のない数で、64 ビットの整数に収まるものを受け付ける。値の範囲（`width` が 1 以上、`threshold` が 255 以下など）と列挙の値（`button` など）はここでは検査せず、CLI の検査と `usage` の結果に任せる。
2. 引数列を作る: `[--session=<s>] [--timeout=<n>]`、コマンドの語（`wait`、`window` など）、オプション、`--`、位置引数の順である。
   - 値を取るオプションは `--<フラグ>=<値>` の 1 語にする（値が `-` で始まってもフラグと解釈されないようにするため）。真偽値は `true` のときだけフラグを置く。配列はフラグを要素ごとに繰り返す。整数は 10 進、矩形は `X,Y,W,H`、点は `X,Y` にする。
   - 位置引数（`launch` のコマンド、`click` の座標、`type` の文字列、`key` の組み合わせ、`inspect node` の ID、`compare` と `test` のパスなど）は、常に `--` の後に置く。負の座標や `-` で始まる文字列も、そのまま位置引数になる。
3. 変換した引数列は、CLI の引数解析（clap）でそのまま解析できなければならない。各ツールについて、変換した引数列を `Cli::try_parse_from` で解析し、期待するコマンドとフィールドになることを単体テストで確かめる。

例: `{"name":"click","arguments":{"session":"s1","x":-5,"y":10,"button":"right"}}` → `scryport --session=s1 click --button=right -- -5 10`。

### 5.7 結果

`tools/call` の結果は次のとおりとする。

| 子プロセスの出力 | 結果 |
| --- | --- |
| stdout が、真偽値の `ok` を持つ 1 つの JSON オブジェクトの 1 行 | `content` は `[{"type":"text","text": <その行（改行を除く）>}]`、`structuredContent` はその JSON、`isError` は `ok` の否定 |
| それ以外（シグナルで終了した、出力がない、JSON でない） | `isError: true`。`text` と `structuredContent` は、サーバーが作る `{"ok":false,"error":{"code":"internal","message":"scryport ended without a result","details":{"exit_code":<整数か null>,"signal":<整数か null>}}}` |
| 引数の誤り（§5.6 の 1） | `isError: true`。`text` と `structuredContent` は `{"ok":false,"error":{"code":"usage","message":...,"details":{"argument":...}}}` |

- 終了コードは結果に入れない（P4-D8）。CLI の `usage`（clap の誤りを含む）も、ほかのエラーと同じく、CLI の JSON を本文とする `isError: true` の結果になる。
- `screenshot` が成功し、`image` が `false` でなければ、テキストの後に `{"type":"image","data":<base64>,"mimeType":"image/png"}` を加える。`data` は、結果の `path` のファイル（CLI が書いた PNG）のバイト列を base64 にしたものである。ファイルが 16 MiB を超える場合と読めない場合は、画像を加えず、代わりに理由を書いたテキストを 2 つ目に加える。結果の `isError` は変えない。
- 結果の JSON は、同じ引数で CLI を実行したときの stdout と同じである（時刻や pid などの値を除く）。

### 5.8 エラー

| 場面 | 応答 |
| --- | --- |
| 行が JSON として解析できない | `-32700` |
| JSON-RPC の要求として不正、行が 16 MiB を超える、実行中の `id` の重複 | `-32600` |
| 未知のメソッド | `-32601` |
| `_meta` の必須のフィールドの欠け、`initialize` の前の旧版の要求、未知のツール（メッセージは `Unknown tool: <name>`）、`params` の `name` が文字列でない、`arguments` がオブジェクトでない、`cursor` の指定 | `-32602` |
| `_meta` の版が対応外 | `-32022`（§5.3） |
| ツールの引数の誤り、CLI のエラー | JSON-RPC のエラーではなく、`isError: true` の結果（§5.7） |

### 5.9 実行、並行、取り消し、終了

- 各 `tools/call` は、サーバーと同じ実行ファイル（`std::env::current_exe`）を §5.6 の引数列で起動する。stdin は `/dev/null`、stdout はパイプ、stderr は `/dev/null` とする（サーバーに `--verbose` があれば、子にも `--verbose` を付けて stderr をサーバーの stderr に引き継ぐ）。子プロセスには `PR_SET_PDEATHSIG` で SIGTERM を設定し、サーバーのメインスレッドから起動する。サーバーが異常終了しても、`test` の子プロセスはセッションを停止してから終わる（§7.1）。
- 呼び出しは並行に実行する。数の上限は設けず、応答は終わった順に返す。`tools/call` の実行中も、ほかの要求（`ping`、`tools/list`、別の `tools/call` など）にすぐ応じる。同じセッションへの同時の呼び出しは、CLI を同時に実行した場合と同じ振る舞いになる。
- `notifications/cancelled` の `requestId` が実行中の呼び出しを指す場合、その子プロセスに SIGTERM を送る。20 秒で終わらなければ SIGKILL を送る。取り消した呼び出しには応答しない。終わった呼び出しや未知の `id` を指す通知は無視する。
  - `test` は、実行中のセッションを停止してから終わる（§7.1）。ただし、シナリオの `launch` の期限が長く（約 15 秒を超える）、取り消しのときにその `launch` が実行中だと、後始末が 20 秒の猶予に収まらずに SIGKILL で終わり、セッションが残りうる。
  - ほかのコマンドは直ちに終わる。`launch` を取り消すと、起動中のセッションが残りうる（CLI の `launch` を途中で止めた場合と同じ）。`sessions` で確かめ、`stop` で止める。
- stdin の終わり（EOF）を読むか、stdout への書き込みに失敗すると、新しい要求を受け付けず、実行中のすべての子プロセスに SIGTERM を送り、それぞれ 20 秒で終わらなければ SIGKILL を送り、すべての子プロセスが終わってから、終了コード 0 で終了する。このとき、実行中だった呼び出しには応答しない。
- サーバー自身はシグナルを扱わない（SIGTERM などで直ちに終了する。子プロセスは `PR_SET_PDEATHSIG` で SIGTERM を受ける）。

### 5.10 例

```
-> {"jsonrpc":"2.0","id":1,"method":"server/discover","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}}}
<- {"jsonrpc":"2.0","id":1,"result":{"supportedVersions":["2026-07-28","2025-11-25","2025-06-18","2025-03-26","2024-11-05"],"capabilities":{"tools":{}},"instructions":"scryport runs ...","resultType":"complete","ttlMs":3600000,"cacheScope":"public","_meta":{"io.modelcontextprotocol/serverInfo":{"name":"scryport","version":"0.1.0"}}}}
-> {"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"status","arguments":{"session":"nope"},"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}}}
<- {"jsonrpc":"2.0","id":2,"result":{"content":[{"type":"text","text":"{\"ok\":false,\"error\":{\"code\":\"session_not_found\",\"message\":\"no such session\",\"hint\":\"start one with: scryport launch -- <command>\"}}"}],"structuredContent":{"ok":false,"error":{"code":"session_not_found","message":"no such session","hint":"start one with: scryport launch -- <command>"}},"isError":true,"resultType":"complete","_meta":{"io.modelcontextprotocol/serverInfo":{"name":"scryport","version":"0.1.0"}}}}
```

## 6. C ABI の Debug Adapter

### 6.1 構成と配布

- `adapters/c/scryport.h`（公開 API）と `adapters/c/scryport.c`（実装）の 2 ファイルである。C11 と POSIX.1-2008 で書き、Linux を対象とする。依存は libc だけである。
- 使い方は 2 通りある。(a) 2 つのファイルをアプリのソースに加えてコンパイルする。(b) `adapters/c/Makefile` で `libscryport.a` を作ってリンクする（`make`、`make check`、`make clean`。出力は `adapters/c/build/`）。`nix build .#c-adapter` は `lib/libscryport.a` と `include/scryport.h` を出力する。
- ヘッダは `extern "C"` で囲み、C++ からそのまま使える。`make check` は、C++17 のプログラムからヘッダを読み込んで各関数を呼び、`libscryport.a` にリンクできることを確かめる。
- Adapter の名前は `scryport-c`、版は `0.1.0` である（`SCRYPORT_C_ADAPTER_NAME`、`SCRYPORT_C_ADAPTER_VERSION`）。Debug Protocol 版 1 を実装する。

### 6.2 API

```c
typedef struct scryport_rect { int32_t x, y, width, height; } scryport_rect; /* window pixels */
typedef struct scryport_json scryport_json;   /* a JSON writer, owned by the adapter */
typedef struct scryport_scene scryport_scene; /* the scene builder of one request */

typedef int (*scryport_state_fn)(scryport_json *out, void *user);    /* write one JSON object; 0 = ok */
typedef void (*scryport_scene_fn)(scryport_scene *scene, void *user);
typedef int (*scryport_metrics_fn)(scryport_json *extra, void *user); /* write key/value pairs; 0 = ok */

typedef struct scryport_config {
    const char *app_name;        /* NULL is "" */
    const char *app_version;
    scryport_state_fn state;     /* NULL: Runtime.getState is not offered */
    scryport_scene_fn scene;     /* NULL: Scene.getTree and Scene.getNode are not offered */
    scryport_metrics_fn metrics; /* NULL: extra is {} */
    void *user;                  /* passed to every callback */
} scryport_config;

void scryport_init(const scryport_config *config);
void scryport_poll(void);
void scryport_shutdown(void);

int scryport_node(scryport_scene *scene, const char *id, const char *type, const char *label,
                  int visible, const scryport_rect *bounds, int children);
scryport_json *scryport_node_props(scryport_scene *scene);
void scryport_begin_children(scryport_scene *scene);
void scryport_end_children(scryport_scene *scene);
int scryport_skip_children(scryport_scene *scene);

void scryport_json_object_begin(scryport_json *w);
void scryport_json_object_end(scryport_json *w);
void scryport_json_array_begin(scryport_json *w);
void scryport_json_array_end(scryport_json *w);
void scryport_json_key(scryport_json *w, const char *key);
void scryport_json_string(scryport_json *w, const char *value);
void scryport_json_int(scryport_json *w, int64_t value);
void scryport_json_uint(scryport_json *w, uint64_t value);
void scryport_json_double(scryport_json *w, double value);
void scryport_json_bool(scryport_json *w, int value);
void scryport_json_null(scryport_json *w);
void scryport_json_raw(scryport_json *w, const char *json, size_t length);
```

- `scryport_init` は、`SCRYPORT_DEBUG_SOCKET` が空でなければ 1 回だけ接続する。設定の文字列は複製する。2 回目の呼び出しは、前の接続を閉じてからやり直す。`scryport_poll` は 1 フレームに 1 回、フレームを表示した直後に呼ぶ。`scryport_shutdown` は接続を閉じてメモリを解放する。どれも、接続していない状態や `init` の前に呼んでも安全である。
- `scryport_node` は Odin の `sp.node` と同じで、引数の順は `id`、`type`、`label`（`NULL` はなし）、`visible`（0 以外で真）、`bounds`（`NULL` はなし）、`children`（直接の子の数。分からなければ -1）である。0 を返したら応答が完成しており、走査を打ち切ってよい。`scryport_node_props` は、直前の `scryport_node` のノードが結果に入る場合だけ書き出し先を返し、そうでなければ `NULL` を返す。アプリはそこに JSON のオブジェクトを 1 つ書く（呼ばなければ `props` なし）。`begin_children`、`end_children`、`skip_children` は Odin の同名の手続きと同じである。
- 構造体で引数を渡す形にしなかったのは、0 で初期化した構造体が `visible` を偽、`children` を 0（子がないことが分かっている）にしてしまい、Odin の既定値（真、-1）と食い違うためである。
- 文字列は NUL で終わる UTF-8 である。不正な UTF-8 は U+FFFD に置き換えて出力する。

### 6.3 振る舞い

C の Adapter は、Odin Adapter（`doc/odin-adapter.md`、`adapters/odin/scryport`）と同じ規則で動く。

- Debug Protocol の §9 の要件（環境変数がなければ何もしない、close-on-exec、ノンブロッキング、`MSG_NOSIGNAL`、1 回だけ接続し再接続しない、アプリのメモリを汚さない、未知のフィールドの無視、16 MiB を超える応答の代わりに `-32000`）をすべて満たす。
- 上限は Odin Adapter と同じである。受信する行は 16 MiB、未送信のデータは 64 MiB（超えると接続を捨てて何もしない状態になる）、1 回の `poll` で読むのは 1 MiB まで、メトリクスの窓は 60 フレームである。
- `Scene.getTree` の `root`、`depth`、`limit`、`type`、`label` と、`parent`、`child_count`、`truncated` の扱いは、Debug Protocol §6.3 と Odin Adapter の `Scene_Builder` と同じである。結果に入らないノードの `props` は書かせない。
- `fps` と `frame_time_ms` は単調な時計（`CLOCK_MONOTONIC`）で測った `poll` の間隔から求め、小数点以下 2 桁で出力する。数値の出力はロケール（`LC_NUMERIC`）によらず `.` を小数点とする。
- 要求の JSON は自前の解析器で読む。入れ子の深さが 64 を超える行は `-32600`（`id` は `null`）とする。`id` は数ならその字句のまま、文字列なら書き直して応答に返す。`depth`、`limit`、`count` は小数点も指数もない整数だけを受け付ける。
- コールバックは `poll` の中で、`poll` を呼んだスレッドで呼ばれる。コールバックが 0 以外を返すか、書き出し API の使い方を誤る（§6.4）と、その要求は `-32000` で失敗する。使い方の誤りのメッセージは Odin Adapter と同じ文言（"the application state could not be encoded"、"the props of a scene node could not be encoded"、"an extra metric could not be encoded"）とし、コールバックが 0 以外を返した場合は "the application failed to produce its state"、"the application failed to produce its metrics" とする。
- メモリは `malloc` 系だけを使う。1 回の `poll` の間だけ使うメモリは `poll` の終わりに解放する。

### 6.4 JSON の書き出し

- 書き出し先（`scryport_json *`）は Adapter が持ち、コールバックの間だけ有効である。
- 状態のコールバックは値をちょうど 1 つ書き、それはオブジェクトでなければならない。`props` も同じくオブジェクト 1 つである。メトリクスのコールバックには、`extra` のオブジェクトを開いた状態の書き出し先が渡され、キーと値の組を 0 個以上書く。
- 次の誤りで書き出し先は失敗の状態になり、以後の呼び出しは何もしない: オブジェクトの外のキー、キーのない値、キーの後のキー、閉じ方の不一致、2 つ目の最上位の値、有限でない `double`、構文として正しくない、または不正な UTF-8 を含む `scryport_json_raw`、入れ子の深さが 64 を超えること、コールバックの終わりで閉じていない入れ子。
- `scryport_json_raw` は、完全な JSON の値 1 つを、検査してからそのまま埋め込む（JSON のライブラリを持つ言語から使うため）。
- 文字列は JSON の規則でエスケープする（`"`、`\`、制御文字）。`double` は往復できる精度（`%.17g` 相当）で出力する。

### 6.5 無効化

- `scryport.c` を `-DSCRYPORT_ADAPTER=0` でコンパイルすると、すべての関数が空になる（`scryport_node` は 0、`scryport_skip_children` は 1、`scryport_node_props` は `NULL` を返す）。ソケットのコードも、文字列 `SCRYPORT_DEBUG_SOCKET` も成果物に含まれない。既定は 1（有効）である。Odin Adapter と同じ理由で、デバッグビルドかどうかには連動させない（Phase 2 §8）。
- ヘッダは有効と無効で同じである。

### 6.6 検証用アプリ

`fixtures/c-adapter/app.c` は、C と Xlib で書いた検証用アプリ `scryport-c-fixture` である。

- 640×480 のウィンドウを (0, 0) に出し、背景を 0x202020 で塗る。4 つの箱を、左上 (40 + 150×i, 180)、120×120 に描く（i = 0〜3、色は順に 0xE53935、0x43A047、0x1E88E5、0xFDD835）。選択中の箱は、内側に幅 6 の白（0xFFFFFF）の枠を描く。描画は X11 のコアの描画だけで、フォントを使わない。
- 左クリックした箱を選択し、箱の外のクリックで選択を外す。クリックの回数を数える。
- 約 16 ms ごとに、イベントを処理し、変化があれば描き直してから `scryport_poll` を呼ぶ。`--title T` でウィンドウのタイトルを変えられる。
- Adapter: アプリの名前は `scryport-c-fixture`、版は `0.1.0`。状態は `{"selected": "box-<i>" か null, "clicks": N}`。シーンは、ノード `panel`（型 `panel`、ラベル `panel`、`bounds` はウィンドウ全体、子は 4）の子として `box-0`〜`box-3`（型 `box`、ラベルは `red`、`green`、`blue`、`yellow`、`props` は `{"selected": 真偽値, "color": "#rrggbb"}`）を出す。メトリクスの `extra` は `{"boxes": 4}` である。
- Cargo のパッケージ `scryport-c-fixture` が、次の 3 つの実行ファイルを作る。`scryport-c-fixture`（Adapter 入り）、`scryport-c-fixture-noadapter`（`-DSCRYPORT_ADAPTER=0` でコンパイルした Adapter にリンクしたもの）、`scryport-c-adapter-test`（`adapters/c/scryport_test.c`。C の単体テスト）。ビルドスクリプトは、環境変数 `CC`（なければ `cc`）で C を `-std=c11 -Wall -Wextra -Wpedantic -Werror` でコンパイルする。

### 6.7 検査

- C の単体テスト（`scryport_test.c`）は、一時ディレクトリに Unix ソケットを作って偽の supervisor になり、`SCRYPORT_DEBUG_SOCKET` を設定して `scryport_init` と `scryport_poll` を呼び、要求と応答を確かめる。Odin Adapter の単体テストと同じ観点（ハンドシェイクと `methods`、6 メソッドの結果、`Scene.getTree` の各条件、`waitFrames` の数え方、標準のエラー、行の再組み立て、上限を超える行と応答、接続の喪失、環境変数がないときに何もしないこと、送りきれないデータの保持、close-on-exec とノンブロッキング）に、書き出し API の誤り（§6.4）とロケールによらない数値の出力を加える。
- `nix flake check` の `checks.c-adapter` は、Nix のサンドボックスで `make check`（C の単体テスト、C++ からの利用、無効化したオブジェクトに `SCRYPORT_DEBUG_SOCKET` が含まれないこと）を実行する。
- 結合テスト `tests/c_adapter.rs`（§9）は、検証用アプリを scryport で起動し、CLI から Adapter を使う。

## 7. Phase 3 の積み残し

### 7.1 `test` の中断

Phase 3 の I-27 で文書だけにした問題を、次のとおり解消する。`test` は、実行の初めから終わりまで SIGINT、SIGTERM、SIGHUP を扱う。

1. シグナルを受けると、実行中のシナリオのセッション（`test` が起動したもの）のログをアーティファクトにコピーし、セッションを停止する（停止の期限は 5000 ms）。ステップの終わりを待たずに停止するので、待機中のステップはセッションがなくなったことで終わる。`launch` の最中なら、`launch` が終わってから停止する（`launch` が失敗した場合は、`launch` が自分で後始末をしている）。
2. 実行中のシナリオは、合格していなければ `error` とし、`failure.error` を `interrupted`（メッセージは `interrupted by <シグナル名>`、`details.signal` にシグナル名）にする。ステップのエラーがあった場合は、Phase 3 の I-22 と同じく、元のエラーを `details.cut_short` に残す。`step` と `action` はそのときのものである。すでに合格していたシナリオはそのままにする。まだ始めていないシナリオは `skipped` とする。
3. `report.json` を書き、stdout に JSON を 1 行出す。`error.code` は `interrupted`、メッセージは `interrupted by <シグナル名> (<skipped> of <n> scenarios were not run)`、`details` は結果のオブジェクト（Phase 3 §7.3）である。
4. その後、受け取ったシグナルの既定の動作で終了する（ハンドラを既定に戻して、同じシグナルを自分に送る）。シェルからは、シグナルで終了したプロセス（終了コード 128+N）に見える。シェルのスクリプトの繰り返しなどが、Ctrl-C で止まるようにするためである。
5. 1〜3 の間に、3 つのシグナルのいずれかをもう一度受けると、待たずにそのシグナルの既定の動作で終了する。このときセッションが残りうる（`visual-testing.md` の手順で止める）。

- `test` を起動したときに無視（SIG_IGN）されていたシグナルは扱わず、無視したままにする（`nohup` で起動した `test` が SIGHUP で止まらないようにするため）。
- 後始末にかかる時間は、最大で、実行中の `launch` の期限と停止の 5 秒の和である。
- `test` の最上位の判定の順序（Phase 3 §7.4）は、シナリオの誤り（`usage`）→ 中断（`interrupted`）→ 全体の期限切れ（`timeout`）→ `test_error` → `test_failed` → 成功、とする。
- `test` 以外のコマンドはシグナルを扱わない（従来どおり）。

### 7.2 読み込み時の検査

`run` のステップの次の誤りを、シナリオの読み込み時に検査する（これまでは実行時に `test_error` になっていた）。誤りは、ほかの誤りと同じく、何も起動する前の `usage`（終了コード 2、Pointer は `/steps/<i>/run`、メッセージは元のエラーのメッセージを含む）とする。

| コマンド | 検査 | これまでの実行時のエラー |
| --- | --- | --- |
| `type` | 文字が印字可能な ASCII であること | `unsupported_character` |
| `key` | 組み合わせの書式、修飾キーの名前、キー名がキー名の表にあること | `unknown_key` |
| `inspect state --pointer` | JSON Pointer の構文（空か `/` で始まる） | `usage` |

X サーバーのキーマップにないキー（名前は正しいがキーボード配列にないもの）は、従来どおり実行時に `unknown_key` になる。

### 7.3 アーティファクトの保護

Phase 3 の I-7 の「`launch` のプログラムと `--cwd` がアーティファクトのディレクトリの中にある場合は、検査の対象にしない」を改める。各シナリオの `launch` について、次のどちらかがアーティファクトのディレクトリの中（そのディレクトリ自身を含む）にあれば、何も消さず、何も作らずに `usage`（`details.path` はアーティファクトのディレクトリ）を返す。目印の有無によらない（ベースラインの場所の検査と同じ）。

- アプリの作業ディレクトリ: `--cwd` があれば、それを `test` の作業ディレクトリに対して解決したもの。なければ `test` の作業ディレクトリ。
- `/` を含むプログラムのパス: アプリの作業ディレクトリに対して解決したもの（`launch` と同じ解決）。`/` を含まない名前は `PATH` から探すので、検査しない。

パスの比べ方は I-7 と同じ（存在する最長の接頭辞をシンボリックリンクも含めて正規化し、残りを字句で解決する）である。

### 7.4 起動のパニックとセッションの所有

Phase 3 の I-6 では、`launch` の処理がパニックした場合、`test` はそのセッションを自分のものとして停止し、ログを読む。しかし、パニックがセッションのディレクトリを作る前に起き、その間に別のプロセスが同じ名前のセッションを作っていた場合（I-6 と同じ競合）、`test` は他人のセッションを止めてしまう。

Phase 4 では、CLI のプロセスは、自分が作ったセッションのディレクトリのデバイス番号と i-node 番号を覚える。`launch` がパニックした後は、そのパスにあるディレクトリが、このプロセスが作ったもの（デバイス番号と i-node 番号が一致する）である場合に限り、自分のセッションとして停止し、ログを読む。そうでなければ触れない。

### 7.5 テストの時間の余裕

合格を期待するのに `timeout_ms` が 1500 である次の 3 つの実行は、1 回の確認（安定の待機 300 ms と撮影、読み込み、比較）に対して余裕が約 2 倍しかなく、CI の負荷で不安定になりうる。`tests/scenario_visual.rs` の次の実行の `timeout_ms` を 3000 に上げる。

- `max_diff_pixels_tolerates_the_two_markers` の、合格を期待する実行（`max_diff_pixels` 162）
- `threshold_and_masks_apply_to_the_comparison` の 2 つの実行（マスクと `threshold` 255）

不一致を期待する実行の `timeout_ms`（1500）は変えない（短いほうが失敗までの時間が短い）。Phase 1〜3 のテストファイルで変えるのはこれだけである。

## 8. CLI 仕様の変更

### 8.1 追加するコマンド

| コマンド | 機能 |
| --- | --- |
| `mcp` | stdio で MCP サーバーとして動く（§5）。`--verbose` で診断を stderr に出す |

- シナリオの `run` のステップには `mcp` を書けない（Phase 3 §6.3 の使えないコマンドに加える）。
- `mcp` はセッションを使わず、`SCRYPORT_SESSION` も見ない（子プロセスの CLI が見る）。

### 8.2 エラーコード

| `error.code` | 終了コード | 意味 |
| --- | --- | --- |
| `interrupted` | 1 | `test` がシグナルで中断された（§7.1）。`test` はこの結果を出力した後、受け取ったシグナルで終了するので、終了コード 1 が使われるのは、シグナルで終了できなかった場合だけである |

既存のエラーコードの終了コードは変えない。終了コードの数も変えない。

### 8.3 静的検査

Phase 1 §4.3 の規約に、次の例外を加える。例外は `#[expect(..., reason = "...")]` で、できるだけ狭い範囲に付ける。

| 規約 | 例外 |
| --- | --- |
| stdout は JSON 1 行のみ | `mcp` の stdout の書き込み関数（`src/mcp/mod.rs` の 1 か所）。MCP のメッセージを 1 行ずつ書く |
| 子プロセスの起動箇所 | `mcp` の子プロセスの起動（`src/mcp/mod.rs` の 1 か所、メインスレッドから、`PR_SET_PDEATHSIG` 付き） |

`clippy.toml` の `std::io::stdout` と `std::process::Command::spawn` の理由の文も、これらを含むように直す。stderr は従来どおり `cli::output::verbose` だけで書く。

### 8.4 互換性

- 既存のコマンドの出力と終了コードは、`test` の中断（§7.1）、読み込み時の検査（§7.2）、アーティファクトの保護（§7.3）を除いて変わらない。
- `PROTOCOL_VERSION` とパッケージの版は変えない（P4-D12）。

## 9. CI と検証用アプリ

- ワークフロー（`.github/workflows/ci.yml`）とコンテナのスクリプト（`ci/container-test.sh`）は変えない。
- 必須ジョブ `test` では、`nix flake check` が `checks.c-adapter`（§6.7）を実行し、`cargo test --workspace` が `tests/mcp.rs`、`tests/c_adapter.rs`、`tests/scenario_safety.rs` を実行する。
- 必須ジョブ `container` では、`ci/container-test.sh` がホストで `cargo build --workspace`（C の検証用アプリを含む）とテストのビルドを行い、テストの実行ファイルを ubuntu のコンテナで実行する。C の検証用アプリは `/nix/store` の libX11 を RUNPATH で見つける。MCP の結合テストも、コンテナの中で `scryport mcp` を子プロセスとして起動する。
- `raylib-odin` ジョブは変えない。
- 結合テストは、Phase 3 と同じく、Phase 4 のエラーコード（`interrupted`）とシグナルによる終了を `tests/p4_support` で扱う。

## 10. セキュリティ

- MCP サーバーは、それを起動した利用者の権限で、CLI と同じことができる（任意のプログラムの起動、ファイルの書き込み、シナリオの実行、セッションの停止）。stdio だけで動き、ネットワークでは待ち受けない。接続する MCP クライアントは、利用者が信頼するものでなければならない。ツールの `annotations` はヒントにすぎず、確認の要否はクライアントが決める。
- スクリーンショットの画像、`inspect` の結果、ログは、MCP の結果としてモデルに渡る。機密情報が写る画面や状態を扱う場合は、CLI と同じく注意する。
- C の Adapter は、Odin Adapter と同じく、環境変数がなければ何もせず、受け取ったデータを信用せず（サイズの上限、構文の検査、入れ子の深さ）、何も実行しない。公開する状態に機密情報を含めないのはアプリの責務である。`-DSCRYPORT_ADAPTER=0` で本番ビルドから除ける。
- `test` のシグナルの処理は、`test` が起動したセッションだけを停止する（§7.4 の所有の規則を含む）。

## 11. 受け入れ基準

| # | 基準 | 確認方法 |
| --- | --- | --- |
| P4-A1 | `scryport mcp` が、版 2026-07-28 の要求（`server/discover`、`tools/list`、`tools/call`）と旧版の `initialize` の手順の両方に §5.3〜§5.4 のとおり応じる。`_meta` の欠け、対応外の版、未知のメソッド、不正な JSON-RPC に §5.8 のエラーを返す。stdout には JSON-RPC のメッセージだけが出て、`--verbose` がなければ stderr は空である | 結合テスト |
| P4-A2 | `tools/list` が §5.5 の 26 個のツールを常に同じ順で返し、`__supervisor` と `mcp` を除く CLI の末端のコマンドとツールが 1 対 1 に対応する。各ツールの変換（§5.6）が CLI の引数解析で期待するコマンドになる | 単体テスト |
| P4-A3 | ツールの結果が、同じ引数で CLI を実行した結果と同じ JSON になり、`isError` が `ok` の否定である。引数の誤りは `usage` の結果、未知のツールは `-32602` になる。`compare` の不一致は `isError: true` で `image_mismatch` になる | 結合テスト |
| P4-A4 | MCP のツールだけで、echo の起動、スクリーンショット（画像の内容が `path` の PNG と一致する）、クリック、キー入力（`-` で始まる文字列を含む）、待機、ログの確認、停止ができ、後にセッションが残らない | 結合テスト |
| P4-A5 | 取り消した `wait_window` には応答がなく、その子プロセスが 2 秒以内に終わる。取り消した `test` は 15 秒以内にセッションを停止して終わる。実行中の呼び出しがあっても、ほかの要求に応じる。stdin を閉じると、実行中の子プロセスを止めてサーバーが終了する | 結合テスト |
| P4-A6 | C の Adapter が、C11（`-Wall -Wextra -Wpedantic -Werror`）でコンパイルでき、C++17 から使え、C の単体テスト（§6.7）に合格する。無効化したビルドにソケットのコードが含まれない | `make check`、`nix flake check` |
| P4-A7 | C の検証用アプリで、`status` の `adapter` が `scryport-c` と 6 つのメソッドを示し、`inspect tree`、`inspect state`、`inspect node`、`inspect metrics`、`wait frames` が使える。ラベル `blue` の箱の `screen_bounds` の中心をクリックすると、状態の `selected` が `box-2` になり、スクリーンショットのその箱の枠が白になる。`--depth 1` で `panel` に `child_count` 4 が付く。Adapter を無効にしたビルドは接続せず、`SCRYPORT_DEBUG_SOCKET` の文字列を含まない | 結合テスト（必須ジョブ） |
| P4-A8 | `test` に SIGINT または SIGTERM を送ると、§7.1 のとおり、待機中のステップを待たずにセッションを停止し、`interrupted` の 1 行と `report.json` を残して、そのシグナルで終了する。後にセッションもアプリのプロセスも残らない。後始末の間の 2 回目のシグナルで直ちに終了する | 結合テスト |
| P4-A9 | §7.2 の誤りが何も起動する前に `usage` になる。§7.3 の指定が何も消さずに `usage` になる。§7.4 の規則で、パニックの後に他人のセッションを自分のものとみなさない | 単体テスト、結合テスト |
| P4-A10 | Phase 1〜3 のテストは、§7.5 の変更を除いて変更なしで通る。既存のコマンドの出力と終了コードは、§8.4 で挙げたものを除いて変わらない | 結合テスト |
| P4-A11 | CI の必須ジョブ（`test` と `container`）で、MCP、C の Adapter、`test` の中断の結合テストが合格する | CI |
| P4-A12 | （任意）実際の MCP クライアント（Claude Code の `claude -p --mcp-config`）から、手順書を読まずにツールの説明だけを頼りに、エージェントが C の検証用アプリでラベルで指定した箱を選択し、状態で確かめられる。使われた MCP の版、ツールの呼び出しの回数、トークン、所要時間を記録する | 実際のエージェントで試行 |

## 12. 実装順序

### M1 — Phase 3 の積み残し

- `test` の中断（§7.1）とエラーコード `interrupted`、読み込み時の検査（§7.2）、アーティファクトの保護（§7.3）、起動のパニック時の所有（§7.4）、テストの時間の余裕（§7.5）
- テスト: P4-A8、P4-A9、P4-A10

### M2 — MCP のツール

- ツールの一覧、引数の検査、CLI の引数列への変換、結果の組み立て、base64
- テスト: P4-A2

### M3 — MCP サーバー

- `scryport mcp`、版の扱い、メソッド、子プロセス、並行、取り消し、終了、静的検査の例外
- テスト: P4-A1、P4-A3、P4-A4、P4-A5

### M4 — C の Adapter

- `adapters/c`、C の単体テスト、C++ からの利用、`Makefile`、`nix build .#c-adapter`、`checks.c-adapter`
- テスト: P4-A6

### M5 — C の検証用アプリ

- `fixtures/c-adapter`、開発シェルへの libX11 の明示、`tests/c_adapter.rs`
- テスト: P4-A7、P4-A11

### M6 — 仕上げ

- `doc/mcp.md`、`doc/c-adapter.md`、`agent-guide.md`、`visual-testing.md`、`phase1.md` の規約の例外の記述、`phase3.md` の改めた決定への注記
- 本書の §2.1 と受け入れ基準の結果
- P4-A12 の試行（任意）

## 13. 未決事項

| 項目 | 決める時期 |
| --- | --- |
| MCP の progress 通知（長い `test` の進み具合） | 利用者からの要望があれば検討する。今は `timeout_ms` と取り消しで扱う |
| MCP の Streamable HTTP の転送 | リモートで使う要望があれば検討する。認可の設計が要る |
| C の Adapter の配布（パッケージ管理、共有ライブラリ） | リポジトリ公開前（Phase 2 §13 の Adapter の配布方法と同じ） |
| Zig、Rust などの言語別の薄いラッパー | 利用者の要望があれば検討する |
