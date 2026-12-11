# scryport Phase 5 — Protocol Extension 仕様

> Status: Draft
>
> [init-plan.md](./init-plan.md) の Phase 5 として、ノードを指定した入力、Phase 4 の残課題の解消、Debug Protocol の拡張（`Renderer.captureFrame`、`Log.subscribe`、`Input.dispatchEvent`）を実装可能な粒度まで具体化する。Wayland、他の OS、操作の記録、aarch64 の CI、配布方式は扱わない（P5-D1）。
> [phase1.md](./phase1.md)、[phase2.md](./phase2.md)、[phase3.md](./phase3.md)、[phase4.md](./phase4.md) の仕様と規約（出力形式、終了コード、期限、後始末、静的検査）を前提とし、本書で変更しない事項はそれらに従う。既存の仕様を変えるのは、Phase 2 の P2-D1（読み取り系のみ）の改定（§6.2）、Debug Protocol の通知の定義（§6.4）、`adapter.log` に `Log.entryAdded` を記録しないこと（Phase 2 §6 の「送受信を記録する」の例外。§6.4）、`move`、`click`、`scroll` の引数の追加（§5）、`scryport mcp --help` の表示（§10.4）、MCP のツールの数と、`inspect_frame` の画像（[phase4.md](./phase4.md) P4-D3 の例外の拡大）、`x` と `y` の片方だけの指定を MCP の側で拒否すること（[phase4.md](./phase4.md) §5.6 の「型だけを検査する」の例外。§10.1）だけである。
> M1〜M7 の実装で決めたこと、仕様の文面から変えたこと、最終レビュー（`origin/main..81bcccb`）の修正は §2.1 に記し、本文も実装に合わせて直した。P5-A1〜P5-A12 のローカルでの確認の結果は §13.1 に記録した。P5-A13〜P5-A15（CI、実クライアントでの接続確認、エージェントの試行）の結果は §13.2 に記録した。
> 実装は、`src/supervisor/logbuf.rs`（ログのバッファ）、`src/cli/events.rs`（`dispatch` のイベントの検査）、`adapters/c`、`adapters/odin`、`fixtures/echo`、`fixtures/c-adapter` と、§4.1 のテストである。利用者向けの文書は `debug-protocol.md`、`agent-guide.md`、`visual-testing.md`、`mcp.md`、`c-adapter.md`、`odin-adapter.md` で、改めた決定と解消した未決事項への注記を `phase2.md`、`phase4.md` に加えた。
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

以下は、仕様の文面が決めていなかったこと、または実装で文面と違う扱いにしたことである。本文の該当箇所も実装に合わせて直してある。I-1〜I-4 は M1（Phase 4 の残課題）、I-5〜I-11 は M2（`--node`）、I-12〜I-19 は M3（`captureFrame` と `dispatchEvent`）、I-20〜I-27 は M4（`Log.subscribe`）、I-28〜I-33 は M5（C の Adapter）、I-34 は M6（C の検証用アプリ）、I-35〜I-38 は M7（Odin Adapter）、I-39〜I-46 は最終レビュー（`origin/main..81bcccb` の差分の確認。Low の L1〜L8、本文の食い違いの D1〜D14、Info）で決めたものである。最終レビューの Low のうち、直したもの（L1〜L3）は I-39〜I-41 に、直さないと決めて文書に書いたもの（L4〜L8）は I-42〜I-46 にある。D1〜D14 は、対応する行を最後の段落にまとめた。

| # | 項目 | 決定 | 理由 |
| --- | --- | --- | --- |
| I-1 | `scryport mcp --help` の実現 | `Mcp` のバリアントに、説明、使い方、2 つのオプション（`--verbose`、`-h, --help`）を手で書いた clap の `help_template` を付ける。`scryport help mcp` も同じテンプレートで表示する。`--session` と `--timeout` は `global = true` のままで、`mcp` に付けても解析され、Phase 4 の I-24 の `usage` になる（I-24 のテストは変えない） | §10.4 は仕組みを実装に任せた。引数の `hide` などと違い、ほかのコマンドのヘルプに触れない。ヘルプの文字列は `tests/mcp_shutdown.rs` の `the_mcp_help_lists_only_its_own_flags` で確かめる |
| I-2 | SIGKILL への切り替えの猶予 | `Server { protocol, tx, running, closing, kill_grace }` の `kill_grace` が猶予で、`serve()` が `KILL_GRACE`（20 秒）を入れる。`Running::cancel(grace)` を呼ぶ側はサーバーの値を渡す。単体テスト 2 つ（`a_call_that_ignores_sigterm_is_killed_after_the_grace`、`a_cancelled_call_is_reaped_without_a_response`）は、取り消しの本番の経路 `shut_down()` から始める | 猶予を変える環境変数やフラグを加えない（P5-D14）。経路を作り直さないほうが、本番と同じ道を確かめられる |
| I-3 | 標準出力の書き込みの失敗の確かめ方 | `tests/mcp_shutdown.rs` の `a_stdout_that_cannot_be_written_ends_the_server` は、`RawMcp` で `scryport --verbose mcp` を起動し、一致しない `wait_window` を実行中にして、テストが持つ標準出力の読み口を閉じてから `ping` を送る。サーバーは最初の書き込み（`ping` の応答）が EPIPE で失敗し（サーバーは応答の前に何も書かない。Rust は SIGPIPE を無視する）、終了コード 0 で終わる。子プロセスは、`wait_window` の `--title` に入れた目印で探して、残らないことを確かめ、標準エラーに `mcp: cannot write to stdout` が出ることも確かめる | §10.5 を具体化した |
| I-4 | 結合テストの補助 | `tests/p5_support/mod.rs`（Phase 5 のテストが共用する。`run`、`run_without_session`、`RawMcp`、`launch_c_fixture`、`inspect_log` など）を加える。`p4_support::execute` は非公開なので、`run` は自分の `execute()` を持つ | Phase 1〜4 のテストファイルを変えない（P5-A12） |
| I-5 | `--node` の位置の求めと入力 | ノードの取得は入力のロックを取る前に行い、取得と入力は要求の期限を共有する。判定の順序は `inspect node` と同じである。成功の出力では、`node` を従来のフィールド（`click` は `ok`、`session`、`position`、`button`、`count`、`move` は `ok`、`session`、`position`、`scroll` は `ok`、`session`、`direction`、`count`、`position`）の後ろに付ける。失敗した場合は X に何も送らない | §5.2、§5.4 の具体化 |
| I-6 | 中心の座標が `i32` に収まらない場合 | 中心は `i32` の範囲に飽和させ（`as` のキャスト）、その後は通常の `out_of_bounds`（`x`、`y`、`screen`、`node`）になる。新しい `reason` は設けない。ノードの `bounds` を画面の座標にずらす計算（`screen_bounds`）は `checked_add` を使い、あふれたら `f64` に切り替える | 範囲外の中心は画面の外であり、既存のエラーで足りる。Adapter が `i64::MAX` を送っても supervisor のスレッドがパニックしない（D8） |
| I-7 | supervisor が受ける `node` と座標の組み合わせ | CLI の clap（`x`、`y` は `required_unless_present = "node"`、`node` は `conflicts_with_all`）に加えて、supervisor も、`node` を `x`、`y`、`window`（`scroll` では `at`、`window`）と同時に受けたら `usage`（"argument 'node' cannot be combined with '<名前>'"）にする | CLI と MCP は送らない組み合わせだが、プロトコルを直接話す呼び出し側が誤った位置に入力することを防ぐ（D8） |
| I-8 | `Scene.getNode` の結果にノードがない | 結果に `node` のオブジェクトがなければ `adapter_error`（`details.reason` は `invalid_result`）にする | Adapter の誤りを位置の計算まで持ち込まない（D8） |
| I-9 | MCP の `move`、`click`、`scroll` | カタログが拒否するのは、`x` と `y` の片方だけの指定（`details.argument` は欠けたほう。メッセージは従来の "missing required argument '<名前>'"）に限る。`x`、`y`、`node` のどれもない `move` と `click`、`node` と座標の組み合わせは CLI に渡し、CLI の `usage` になる。`move` と `click` の `x`、`y` を「必須」にしていた Phase 4 の単体テストの 1 件は、この規則に合わせて変えた | `node` と座標の組み合わせの検査を 1 か所（CLI）に置く（§10.1、D9） |
| I-10 | echo の `--adapter-odd-nodes` | 奇妙なノードは `bounds` を持たず（`Node.bounds` は `None`）、`to_json` が出す生の JSON を別のフィールド `bounds_json` に持つ。X のボタンの押下の判定（`hit_node`）は `bounds` を見るので、奇妙なノードは判定に入らない | 既存の入力のテストを変えない。`--node` の失敗の経路だけを試せる |
| I-11 | `move`、`click`、`scroll` の MCP の引数の順 | `node` は `move` で `y` の後、`click` で `y` の後で `button` の前、`scroll` で `at` の後で `window` の前に置く。`x` と `y` は、任意の整数の位置引数として CLI の引数列に変換する | `scryport --help` の順と CLI の位置引数の順に合わせる |
| I-12 | `frames/` と生のファイルの名前 | `frames/`（0700）は最初の `inspect frame` で作る（`create_session_dir` では作らないので、セッションのディレクトリの構成は変わらない）。生のファイルは `frames/<n>.rgba` で、`n` は supervisor のプロセスの `AtomicU64` の通し番号であり、すでにある名前は飛ばす | §6.3 は名前を決めていなかった。1 つのプロセスは 1 つのセッションを受け持つ（D7） |
| I-13 | supervisor が確かめること | 応答の `frame` が 0 以上の整数であることも確かめる。ファイルは `O_NOFOLLOW`、`O_CLOEXEC` で開き、期待する大きさより 1 バイト多くまで読む。メッセージは "the Debug Adapter returned an invalid frame: <理由>"（`details` は `{reason: "invalid_frame", message}`） | 読む間に大きさが変わるファイルも拒否する |
| I-14 | `shots/` の番号 | `inspect frame` の PNG の番号は、フレームを確かめた後に取る | 失敗した取得が番号を使わない（D7） |
| I-15 | `dispatch` の出力 | `frame` と `events` は Adapter の結果の値をそのまま写す（なければ `null`） | supervisor は結果の中身を作り直さない |
| I-16 | `dispatch` のイベントの正規化 | `type` を先頭に、フィールドを §6.5 の順に並べる。`key` は `keymap::keysym_from_name` と `keysym_name` を通した正規の名前にする（`enter` は `Return`、`Page_Up` は `Prior`、`Page_Down` は `Next`）。clap の検査の誤りは、"invalid value '<引数>' for '<EVENTS>': event <i>: ..." という `usage` になる | 正規の名前は、キー名の表の最初の名前である（§7.1）。Adapter はキー名の表を持たなくてよい |
| I-17 | シナリオのステップ | `inspect frame --output` の相対パスは `resolve_outputs` がアーティファクトのディレクトリに対して解決する。`dispatch` の誤った JSON は clap が読み込み時に拒否する（Pointer は `/steps/<i>/run`）ので、`check_run` は変えない | §7.1 の具体化。`tests/adapter_frame_dispatch.rs` の `the_commands_work_in_scenario_steps` が確かめる |
| I-18 | MCP の `dispatch` と `inspect_frame` | `events` の型 `Kind::Objects`（スキーマは `{type: array, items: {type: object}, minItems: 1}`）は、オブジェクトの配列であることだけを検査し、`--` の後の 1 語（`serde_json::to_string` のコンパクトな JSON）に変換する。`inspect_frame` の画像は、`screenshot` と同じ `image` 引数の仕組みで添える（`image` が `false` でなければ、成功した結果の `path` の PNG） | P4 §5.6 と同じ分担。`screenshot` と `inspect_frame` だけが MCP 専用の引数を持つ |
| I-19 | echo の拡張の内部 | `Adapter::poll` は、その回に渡されたイベントを返す。`AppView` に `frame()` を加える（既定は `None`）。`--adapter-ext` は `Config.ext`。`frame-short@N`、`frame-missing@N` は `captureFrame` の要求だけを数え（形の誤った要求も数える）、全要求を数える異常系の表からは外す。`pointer_down` は、ボタンの名前によらず押下として扱う。Adapter が接続しない echo のログは毎フレーム捨てる | テスト用の Adapter の内部の都合（§8.3）。§9.1 に反映した（D13） |
| I-20 | ログのバッファの置き場 | `LogBuffer`（`src/supervisor/logbuf.rs`）は、メインのロックの下の `Inner` のフィールドである。Adapter のスレッドが 1 件ずつ O(1) で加えて、`notify_all` する。`wait log` は、ロックの下で `entries_after(scanned, level)` の複製と `last_seq`、アプリと Adapter の状態を取り、ロックを外してから正規表現で照合し、前回の後に届いた項目だけを調べる | 正規表現の照合をロックの下でしない（D11） |
| I-21 | 購読の状態と判定の順序 | 状態は `None`、`Requested`（`connected` にする前に送る）、`Active`、`Failed`（JSON-RPC のエラー）で、接続を閉じると `None` に戻る（項目は残す）。`activated()` は、一度でも要求を送ったセッションで真のままである。`inspect log` と `wait log` の判定は、ディスプレイの喪失、失敗した購読（`adapter_error`）、`activated()`（バッファを返す）、アプリの状態、Adapter の状態の順である。失敗した購読が `activated()` より先である | §7.3 の順序を直した。`subscribed` は、`Active` か `Requested` で Adapter が `connected` のときだけ真（D12） |
| I-22 | `Log.entryAdded` の記録 | 正しい形の通知は `adapter.log` に書かない。`Log.subscribe` を送っていない接続の通知と失敗した購読の接続の通知は何も記録せずに捨てる。形の誤った通知は `ignored a malformed Log.entryAdded: <理由>` の 1 行を書く。購読の応答は `log subscription active`、失敗は `log subscription failed with error <code>: <message>`（`supervisor.log` にも）を書く。`id` を持つ `Log.entryAdded` は通知ではなく、従来どおりプロトコル違反である | 勝手に送られる通知で `adapter.log` を埋めさせない（D5） |
| I-23 | 8 MiB を超える 1 件 | バッファに入れてすぐに捨てる。番号は使い、`missed` に数える | 8 MiB の上限を厳密に守り、メッセージは変えない（D6） |
| I-24 | `wait log` の終わり方 | 呼ぶ前にアプリが終了していれば `app_not_running`、待つ間に終了すれば `app_exited`、Adapter が切れてアプリが動いたままなら `APP_GONE_GRACE` 待ってから `adapter_not_connected`、期限は `timeout`（`details` は `{timeout_ms}`）。どの場合も、届いた項目を先に調べる | §7.2 の具体化（D11） |
| I-25 | CLI の引数 | `inspect log` の `--tail` は 1〜10000（既定 50）。`wait log` の `--match` は `-` で始まる値を受け付ける。`--level` は clap の `ValueEnum`（`debug`、`info`、`warn`、`error`）。`--match` の正規表現は `run_parsed` とシナリオの `check_run` で検査し、"invalid --match regex: ..." の `usage` にする | `wait window --title` と同じ扱い |
| I-26 | echo のログ | キューは 1,000 件（あふれは捨てて数え、`dropped` は次にキューに入った項目に付く）。メッセージは 65,536 バイトで UTF-8 の境界に切って U+2026 を付ける。`Log.subscribe` は `{frame}` を返し、何度でも同じ。`poll` ごとに、要求への応答の後で、最大 256 件を送り、未送信が 1 MiB 以上なら送らない。この 1 MiB の確認は 1 回の `poll` の初めに 1 度だけ行う（C と Odin は I-28 のとおり 1 件ごと）。項目の `frame` は、`log` が呼ばれたときの Adapter のフレーム番号である | echo が出すのは自分の短い ASCII のメッセージだけで、`poll` あたり 256 件でも数十 KB にしかならず、1 件ごとに確かめる必要がない（L7） |
| I-27 | echo のアプリのログ | `echo started`（Adapter を作った直後）、`button_press <ボタン> <x> <y>`、`key_press 0x<keysym>`、`dispatched <type>`、`--adapter-log-burst N` の `burst <i>`、`--adapter-log-rate N` の `tick <ループのフレーム> <i>`。`--adapter-ext` と `--adapter` の両方があるときだけ有効（`log_enabled`） | §9.1 に書いたものの具体化 |
| I-28 | 未送信のデータ 1 MiB の確認の頻度 | C と Odin の Adapter は、`Log.entryAdded` を 1 件書く前ごとに確認する。§6.4 と §6.6 の 10 を直した | 制御文字は `\u00XX` になり、行はメッセージの約 6 倍になりうる（65,536 バイトで約 393 KB）。1 回の `poll` の初めだけの確認では、256 件で 64 MiB の上限に近づきうる。`poll` の後に決めた変更である（D1） |
| I-29 | メッセージを切る位置と不正な UTF-8 | 切るのは生のバイトに対して（UTF-8 の文字の先頭まで最大 3 バイト戻る）。不正な UTF-8 の U+FFFD への置き換えは、行を書くときに行うので、切った後のメッセージが 65,536 バイトを超えることがある。supervisor は長さを制限しない（行の上限 16 MiB まで） | 切る位置を決めてから置き換えを行う実装が単純で、置き換えで膨らんでも上限を超えない（D2） |
| I-30 | C の Adapter の検査と後始末 | `params.path`、イベントの `key`、`text` の NUL バイトは `-32602`（"'path' must not contain a NUL byte"、"event <i>: '<key\|text>' must not contain a NUL byte"）。行の間隔の絶対値 × (height - 1) が `PTRDIFF_MAX` を超えれば "the frame size is invalid"。2 回目の `scryport_frame_rgba` は、1 回目のファイルも消して要求を失敗させる。`pixels` が `NULL` なら "the application failed to produce a frame"。既存のファイルは、作れなかった場合に消さない | C の文字列として渡すため、NUL を黙って切らない。Odin も同じ答えにする（D4） |
| I-31 | C のログの出し方 | `Log.entryAdded` は `queue_message`（常に `id` を書く）を通さず、書き込みバッファに直接書く。`poll` の終わりで、要求への応答と `answer_due` の後に出すので、`Log.subscribe` の応答が必ず先になり、コールバックの中のログも同じ `poll` で出る。`dropped` は、あふれの後に最初にキューに入った項目に付ける（キューに入れるときに付けるので、購読の前でも付く）。キューは 1,000 件のリングで、最初の `scryport_log` で確保する。`frame` は `poll` の回数（最初の `poll` の前は 0）。`scryport_log` は、Adapter が接続していないときと `config.log` が 0 のときは何もしない | §6.4 の具体化 |
| I-32 | C の API の並び | `scryport_config` の末尾に `capture`、`dispatch`、`log`。新しい関数は、ヘッダの中で `scryport_poll` と `scryport_shutdown` の間に置く（宣言の順は ABI に関係しない）。`SCRYPORT_C_ADAPTER_VERSION` は `0.1.0` のまま | P5-D3、P5-D10 |
| I-33 | C の単体テスト | 新しい 15 のテスト（`scryport_test.c`）は、既存の偽の supervisor の中で、新しいメソッドが設定のときだけ公開されること、行の間隔の 4 通りの画素、既存のファイルとシンボリックリンクに書かないこと、12 通りの失敗がファイルを残さないこと、7 種類のイベントと 64 個、30 通りの不正な要求、最初の拒否で止まること（`data.index`）、ログの順序と 256 件、1,000 件のキューと `dropped`、切り詰め、何もしない場合、1 MiB のバックログ、コールバックの中のログを確かめる。ビルドを無効にしたテストは、`scryport_frame_rgba(NULL, ...)` が -1 で `scryport_log` が何もしないことも確かめる | P5-A8 |
| I-34 | C の検証用アプリの `--ext` の詳細 | `app` に `dirty` を加え、`dispatch` が選択を変えたら `poll` の後に描き直す。`capture` は、`dirty` なら先に描いてから `XGetImage` で読む。`dispatch` は、左以外のボタンの `pointer_down` も扱わない。`capture` はウィンドウの全体が画面の内側にあることを要する（最終レビューの Info。§9.2） | `scryport_poll` の中で `dispatch` が呼ばれるので、描き直しをアプリの状態に持たせる |
| I-35 | Odin の `frame_rgba` | `stride` は負にできない。`stride` が `width × 4` 未満、または `pixels` が `(height - 1) × stride + width × 4` バイトに足りなければ "the frame size is invalid"。`nil` か空の `pixels` は "the application failed to produce a frame"。キャプチャのコールバックの外で呼ぶと、何も失敗させずに `false` を返す。`false` を返した呼び出しは、コールバックが `true` を返しても要求を失敗させる | Odin のスライスの制約と、C にない長さの検査に対応する最も近い C のメッセージを使う（§8.2 を直した。D3） |
| I-36 | Odin のエラーデータ | `Rpc_Error` は変えず、`send_error` に省略可能な `data_index := -1` を加え、`dispatch` が `^int` の出力引数でイベントの番号を返す。`Frame_Builder`、ファイルの書き込み、ログのキューは `adapter.odin`、イベントの解析と `write_capture`、`write_dispatch` は `rpc.odin` にある。`-define:SCRYPORT_ADAPTER=false` の版では `Frame_Builder` は空の構造体である | Odin は、フィールドより少ない値の位置指定のリテラルを受け付けず、既存のコードは 2 値のリテラルを使う |
| I-37 | Odin のイベントの文字列 | `Event.key` と `Event.text` は、`Dispatch_Proc` の呼び出しの間だけ有効である（リクエストを解析した一時領域のスライス）。NUL バイトの拒否は C と同じにする | C の `scryport_event` の文字列と同じ寿命にそろえる（D4） |
| I-38 | `checks.odin-adapter` | `runCommand "scryport-odin-adapter-test"`（`nativeBuildInputs = [pkgs.odin]`、`src` は `adapters/odin` の fileset）。`odin check -no-entry-point -vet` を Adapter ありとなしで実行し、`odin test -define:ODIN_TEST_FANCY=false -out:$TMPDIR/scryport_test` を実行する。サンドボックスで動いたので、`ci.yml` の代替は不要で、ワークフローは変えていない | P5-D12。テストがファイルを書くときは `$TMPDIR` を使い、なければ `/tmp` を使う |
| I-39 | 取得が期限切れになったときの生のファイル（L1） | `static FRAMES_IN_FLIGHT: Mutex<BTreeSet<u64>>` を `FRAME_FILE_SEQ` の隣に置き、`RawFrame` は作ったときに番号を入れ、`Drop` で消す。`inspect_frame` は、`ensure_frames_dir` の後に、`sweep_frames` で、`frames/<n>.rgba` のうち集合にない番号のものを消す。掃除と新しい番号の登録は 1 つのロックの中で行う。期限切れの後のファイルは、次の `inspect frame` まで残る。§6.3 に反映した | 最終レビュー L1。要求を送る前に番号を登録し、Adapter は応答の前に書き、後の要求の番号は大きいので、実行中のファイルを消さない |
| I-40 | 失敗した購読の判定のテスト（L2） | `a_failed_subscription_is_an_adapter_error_even_with_an_active_buffer`（`handlers.rs`）が、`inspect_log` と `wait_log` が `adapter_error`（終了コード 1、メッセージに Adapter のメッセージ、`details` は JSON-RPC のエラー）になること、`log_subscription_reset()` の後は `subscribed` が偽のバッファに戻ることを確かめる | 最終レビュー L2。判定の順序（I-21）を固定する |
| I-41 | SIGKILL のテストの余裕（L3） | 猶予を 300 ms から 1 秒にして、100 ms 後の確認を残す。テストは約 1 秒かかる。本番の 20 秒は変えない | 最終レビュー L3。遅い CI で、100 ms 後の確認が猶予を過ぎるのを避ける |
| I-42 | `wait log` が見るのは残っている項目だけ（L4） | 直さない。`--since` がバッファの先頭より古い場合や、1 回の待ちの間に 10,000 件以上届いた場合、捨てられた項目に一致するものは見つからず、`missed` も返らない。§7.2、`agent-guide.md`、`mcp.md` に書いた | 最終レビュー L4。出力の形は §7.2 で決めてある。ログが多いときは `inspect log` の `missed` で確かめる |
| I-43 | 期限切れの `dispatch` が後で効くことがある（L5） | 直さない。Debug Protocol に取り消しはない。`timeout` の後は、アプリの状態を確かめてから送り直す。§7.4、`agent-guide.md`、`mcp.md` に書いた | 最終レビュー L5。読み取りだけの `inspect` と違い、`dispatch` はアプリを変える |
| I-44 | `EVENTS` の引数の上限（L6） | 直さない。Linux の 1 つの引数の上限は 131,072 バイトで、4096 バイトの `text` を 64 個並べると約 270 KB になる。MCP では `internal`（"cannot start scryport: Argument list too long"）になる。§7.1 と `mcp.md` に書いた | 最終レビュー L6。シナリオのステップは影響を受けない。`type` の長い文字列にも同じ上限がある |
| I-45 | echo の 1 MiB の確認（L7） | 直さない。echo は 1 回の `poll` の初めに 1 度だけ確認する（I-26）。C と Odin は 1 件ごと（I-28）。§6.4、§9.1 に書いた | 最終レビュー L7。echo はテスト用の Adapter で、短い ASCII のメッセージしか出さない |
| I-46 | 大きな `inspect log` の出力（L8） | 直さない。制御ソケットの応答に大きさの上限はなく（`src/session/protocol.rs` は 1 行を上限なしで読む）、`inspect log --tail 10000` は満杯のバッファ（メッセージ 8 MiB、行は最悪で約 48 MiB）を返しうる。MCP では `content` と `structuredContent` に 2 度入る。`--since <last_seq>` と小さい `--tail` を使うように、§7.2、`agent-guide.md`、`mcp.md` に書いた | 最終レビュー L8。件数と大きさに上限があり、呼び出し側が求めたときだけ起こる。既存の `inspect tree` や `inspect state` の最大 16 MiB の結果も同じように通る |

最終レビューの本文の食い違い（D1〜D14）は、次の行に反映した（本文も直してある）。D1 は I-28（§6.4、§6.6 の 10）、D2 は I-29（§6.4）、D3 は I-35（§8.2）、D4 は I-30 と I-37（§6.3、§6.5、§8.1、§8.2）、D5 は I-22（§6.4）、D6 は I-23（§6.4）、D7 は I-12 と I-14（§6.3）、D8 は I-6 から I-8、D9 は I-9（§10.1）、D10 は I-1（§10.4）、D11 は I-20 と I-24（§7.2、§7.3）、D12 は I-21 の `subscribed` と §7.2 の出力のフィールドの順序、D13 は I-19 と I-27（§9.1）、D14 は §13.1 の「実装したが、テストで通していない経路」に書いた。最終レビューの Info（C の検証用アプリの `XGetImage` は、ウィンドウの全体が画面の内側にあることを要する）は I-34 と §9.2 にある。 --- |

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

- `params.path` は、supervisor がセッションディレクトリの `frames/`（0700。最初の `inspect frame` で作る）の中に選んだ、まだ存在しないファイル `<n>.rgba` の絶対パスである。`n` は supervisor のプロセスの通し番号で、すでにある名前は飛ばす。
- Adapter はアプリのコールバックから画素を受け取り、そのパスにファイルを作って書く。ファイルは `O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC`、モード 0600 で作り、既存のファイルやシンボリックリンクには書かない。内容は、上の行から順に、1 行あたり `width × 4` バイト（R、G、B、A の順、行の間に詰め物なし）、合計 `width × height × 4` バイトである。書き終えて閉じてから応答する。
- 結果は `{"frame": N, "width": W, "height": H, "format": "rgba8"}` である。`format` は版 1 では `rgba8` だけである。
- 幅と高さは 1 以上で、画素数（`width × height`）は 2^26（67,108,864。RGBA8 で 256 MiB）以下である。`compare` が読む PNG の上限と同じである（Phase 3 §5.1）。
- エラー（`-32000`）: コールバックが失敗した、または画素を渡さなかった（"the application failed to produce a frame"）、画素数が 2^26 を超える（"the frame is too large"）、幅か高さが 1 未満、または行の間隔の絶対値が `width × 4` より小さい（"the frame size is invalid"）、ファイルを書けなかった（"the frame could not be written: <理由>"）。失敗した場合、Adapter は書きかけのファイルを消す。既存のファイルやシンボリックリンクは消さない（作れなかった場合、`<理由>` は "File exists" などである）。1 回の要求で画素を 2 回渡すと要求は失敗し、1 回目のファイルも消す。`params.path` が文字列でなければ `-32602`（"'path' must be a string"）、NUL バイトを含んでいれば `-32602`（"'path' must not contain a NUL byte"）。
- C と Odin の Adapter の細かい扱いの違いは §8.1、§8.2 にある（C は負の行の間隔を受け付け、行の間隔の絶対値 × (height - 1) が `PTRDIFF_MAX` を超える場合も "the frame size is invalid" にする。Odin は負の行の間隔を受け付けず、`pixels` の長さが足りない場合も "the frame size is invalid" にする）。
- ファイルへの書き込みは `poll` の中で行う。640×480 で 1.2 MB、1920×1080 で 8.3 MB の書き込みであり、メモリ上のファイルシステムでは数 ms である。

#### supervisor の処理

- supervisor は、結果の `width`、`height` が 1 以上の整数で画素数が上限以下であること、`format` が `rgba8` であること、`frame` が 0 以上の整数であること、`path` が通常のファイル（シンボリックリンクでない）で大きさが `width × height × 4` であることを確かめ、読み込んで PNG（RGBA8）に書く。ファイルは `O_NOFOLLOW` で開き、期待する大きさより 1 バイト多くまで読んで、読む間に大きさが変わったファイルも拒否する。PNG の置き場所は `screenshot` と同じである（`--output`、なければセッションディレクトリの `shots/` の通し番号）。通し番号は、フレームを確かめた後に取るので、失敗した取得は番号を使わない。
- 確かめられなかった場合は `adapter_error`（メッセージは "the Debug Adapter returned an invalid frame: <理由>"、`details.reason` は `invalid_frame`、`details.message` に理由）。
- 生のファイルは、成功しても失敗しても消す。期限を過ぎて見捨てた要求に Adapter が後から書いたファイルは、次の `inspect frame` の始めに消す（supervisor は、実行中の要求の番号の集合を持ち、`frames/<n>.rgba` のうち集合にない番号のものを消す。番号は要求を送る前に集合に入れ、Adapter は応答の前にファイルを書き、後の要求の番号は大きいので、実行中の要求のファイルを消すことはない）。それまでは、セッションの終了時にディレクトリごと消えるまで残る（1920×1080 で 8.3 MB。最終レビュー L1）。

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
- `Log.subscribe` を受けたら、その応答を送り、以後の `poll` で（要求への応答を終えた後に）キューのログを古い順に `Log.entryAdded` の通知として送る。応答は必ず最初の通知より前に出る。コールバックの中で渡されたログも、同じ `poll` で送る。1 回の `poll` で送るのは最大 256 件で、通知を 1 件書く前ごとに、未送信のデータ（書き込みバッファのまだ送れていない分）が 1 MiB 以上あるかを調べ、あれば、その回はそれ以上送らない（C と Odin。実装で決めた規則で、最終レビュー D1）。1 件の行はメッセージより大きくなりうる（制御文字は `\u00XX` と書くので、65,536 バイトで約 393 KB）ため、`poll` の初めに 1 度だけ調べる方式では、256 件を書いて未送信のデータの上限（64 MiB。超えると接続を捨てる）に近づきうる。echo は、自分の短い ASCII のメッセージしか渡さないので、1 回の `poll` の初めに 1 度だけ調べる（最終レビュー L7）。いずれも、ログが多くても接続を失わないようにするための規則である。
- `params` は `{"frame", "level", "message"}` と、あれば `"dropped": K`（K は 1 以上）である。`dropped` は、その項目をキューに入れる前に、キューがあふれて捨てた件数（前に `dropped` を付けた項目より後の分）である。件数は、捨てた後に最初にキューに入った項目に付く（キューに入れるときに付けるので、購読の前でも付く）。捨てた後にログが渡されなければ、件数は次のログが渡されるまで送られない。`frame` は `log` が呼ばれたときのフレームの番号（それまでの `poll` の回数）で、最初の `poll` の前に渡されたログは 0 である（Debug Protocol の `frame` は 1 から数えるが、この項目だけは 0 になりうる）。
- メッセージが 65,536 バイトを超える場合は、生のバイトを UTF-8 の文字の先頭（最大 3 バイト戻る）まで戻して 65,536 バイト以下に切り、U+2026（`…`）を付ける。不正な UTF-8 の置き換え（U+FFFD）は、行を書くときに行うので、切った後のメッセージは、置き換えにより 65,536 バイトを超えることがある。JSON のエスケープ後の行は、最大で 6 倍ほどになる。supervisor は、メッセージの長さを制限しない（行の上限 16 MiB の範囲で受け取る。最終レビュー D2）。
- `Log.subscribe` の `params` は空のオブジェクトである。結果は `{"frame": N}`。2 回目以降も同じ結果を返す（購読は 1 つだけ）。

#### supervisor の側

- supervisor は、ハンドシェイクが成功し、`methods` に `Log.subscribe` があれば、Adapter の状態を `connected` にする前に `Log.subscribe` を送る。CLI から見て `connected` になった時点で、購読は送ってある。
- `Log.entryAdded` は、その接続で `Log.subscribe` を送った後だけ受け付ける。`Log.subscribe` を送っていない接続の通知と、購読が失敗した接続の通知は、何も記録せずに捨てる（失敗した購読は、以後の項目を受け付けない。最終レビュー D5）。`params` がオブジェクトで、`frame` が 0 以上の整数、`level` が 4 つの水準のいずれか、`message` が文字列、`dropped` があれば 1 以上の整数のときだけ、バッファに加える。そうでなければ捨て、`adapter.log` に 1 行（`ignored a malformed Log.entryAdded: <理由>`。理由は `params is not an object`、`frame is not an integer >= 0`、`level is not one of debug, info, warn, error`、`message is not a string`、`dropped is not an integer >= 1`）記録する（プロトコル違反にはしない。Adapter を閉じると以後のすべてが使えなくなるため）。`id` を持つ `Log.entryAdded` は通知ではないので、従来どおりプロトコル違反である。
- 各項目に、セッションの中で 1 から始まる通し番号 `seq` と、受け取った時刻 `time_ms`（エポックからのミリ秒）を付ける。
- バッファは最大 10,000 件、メッセージの合計 8 MiB で、超えると古いものから捨てる。捨てた項目の番号は欠ける。1 件だけで 8 MiB を超える項目は、バッファに入れてすぐに捨てる（番号は使い、`missed` に数える。最終レビュー D6）。
- バッファはセッションが終わるまで残る。Adapter が切断しても、アプリが終了しても、読める（クラッシュの直前のログを読むため）。Adapter が再接続すると、新しい接続でも購読し、番号は続きから付ける。
- 正しい形の `Log.entryAdded` の行は `adapter.log` に記録しない（ログが多いと `adapter.log` の上限 16 MiB を埋め、要求と応答が記録されなくなるため）。ほかの通知（echo の異常系の `Log.message` を含む）、不正な JSON、すべての応答は従来どおり記録する。購読の送信と、その応答またはエラーも記録する（応答が成功なら `log subscription active`）。
- `Log.subscribe` がエラーを返した場合は、その接続の購読は失敗とし、`log subscription failed with error <code>: <message>` の 1 行を `supervisor.log` と `adapter.log` に記録する。以後、`inspect log` と `wait log` は `adapter_error` を返す（§7.3）。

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
- `events` は 1〜64 個のイベントの配列である。Adapter は、全部のイベントの形（`type`、その種類に必要なフィールドとその JSON の型、32 ビットの整数の範囲、`button` の名前）を検査してから、順にアプリのコールバックに渡す。知らないフィールド（とその種類に要らないフィールド）は無視し、アプリには渡さない（Debug Protocol §3）。キー名の表、`dx` と `dy` の範囲、`text` の長さは CLI が検査する（§7.1）。形が誤っていれば何も渡さずに `-32602`（"'events' must be an array of 1 to 64 events"、"event <i>: ..."。例: "event 0: 'button' must be left, middle or right"、"event 1: unknown type 'jump'"（型の名前は 256 バイトまで）、"event 2: 'key' must be a non-empty string"、"event 3: 'x' must be an integer from -2147483648 to 2147483647"）。`key` と `text` に NUL バイトを含むイベントも `-32602`（"event <i>: '<key|text>' must not contain a NUL byte"。C の文字列として渡すためで、Odin の Adapter も同じ答えにする）。
- アプリのコールバックが、そのイベントを扱った（成功）か扱わなかったかを返す。扱わなかった場合、後のイベントは渡さずに `-32000`（"the application did not handle event <i> (<type>)"、`data` は `{"index": i}`）とする。それより前のイベントは渡し終えている。
- 結果は `{"frame": N, "events": K}`（K は渡したイベントの数。成功ならすべて）。`frame` はイベントを渡した `poll` のフレームである。
- イベントはアプリの入力処理にそのまま渡り、多くのアプリでは次のフレームの更新で反映される。エージェントは `dispatch` の後に `wait frames` を使う。

### 6.6 Adapter の実装要件の追加

Debug Protocol §9 の要件に、次を加える。

9. `Renderer.captureFrame` のファイルは、`params.path` に、既存のファイルやシンボリックリンクに書かない方法（`O_CREAT | O_EXCL | O_NOFOLLOW`、モード 0600、close-on-exec）で作る。失敗した場合は書きかけのファイルを消す。
10. ログは §6.4 の上限（キュー 1,000 件、1 回の `poll` で 256 件、通知を 1 件書く前に未送信のデータが 1 MiB 以上なら送らない、メッセージ 65,536 バイト）を守り、ログのために接続を失わない。`Log.entryAdded` は `Log.subscribe` に応答した後だけ送る。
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
  - `EVENTS` は、イベントの JSON オブジェクト 1 つか、1〜64 個の配列である（§6.5）。1 つのコマンドライン引数なので、Linux の 1 つの引数の上限（`MAX_ARG_STRLEN`、131,072 バイト）を超える JSON は実行できない（例: 4096 バイトの `text` を 64 個並べると約 270 KB）。シェルでは `exec` が失敗し、MCP では子プロセスを起動できず `internal`（"cannot start scryport: Argument list too long"）になる。`type` の長い文字列にも従来から同じ上限がある。実際の `dispatch` は 1 回に数個のイベントで足りるので、大きくなる場合は呼び出しを分ける。シナリオのステップは `test` がプロセスの中で実行するので、この上限を受けない（最終レビュー L6）。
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

- 出力のフィールドの順序は、`inspect log` が `ok`、`session`、`entries`、`last_seq`、`missed`、`truncated`、`subscribed`、項目が `seq`、`frame`、`time_ms`、`level`、`message`、あれば `dropped`、`wait log` が `ok`、`session`、`entry`、`last_seq`、`dispatch` が `ok`、`session`、`frame`、`events`、`inspect frame` が `ok`、`session`、`path`、`width`、`height`、`frame` である。
- `entries` は、番号が `--since` より大きく、水準が `--level` 以上の項目のうち、新しいものから最大 `--tail` 件を、古い順に並べたものである。`truncated` は、条件に合う項目がそれより多かったことを示す。
- `last_seq` はバッファの最新の項目の番号（項目がなければ 0）で、次の `--since` に使う。
- `missed` は、番号が `--since` より大きいのに、バッファから捨てられていて返せなかった項目の数である（`--level` によらない）。`--since` が `last_seq` より大きければ 0 である。
- 項目の `dropped` は、Adapter がその項目の直前に捨てた件数である（あれば）。
- `subscribed` は、現在の接続で購読しているか（`false` なら、以後の項目は届かない）を示す。購読の要求を送ってあるか応答が成功で、Adapter が `connected` のときだけ `true` である。
- 1 回の `inspect log` は、最大 10,000 件・合計 8 MiB のメッセージを返しうる。制御文字は JSON で `\u00XX`（6 バイト）になるので、行は最悪で約 48 MiB になり、MCP では同じ内容が `content` と `structuredContent` に 2 度入る。制御ソケットの応答に大きさの上限はない（既存の `inspect tree` や `inspect state` の最大 16 MiB の結果と同じ扱い）。呼び出す側が `--since <last_seq>` と小さい `--tail` を使うことで避ける（最終レビュー L8）。

`wait log`:

```json
{"ok":true,"session":"default","entry":{"seq":42,"frame":815,"time_ms":1796898503601,"level":"info","message":"selected box-2"},"last_seq":42}
```

- 番号が `--since` より大きく、水準が `--level` 以上で、メッセージが `--match` に一致する最初の（最も古い）項目を返す。すでにバッファにあれば、すぐに返す。
- 期限までに来なければ `timeout`（4。`details` は `{timeout_ms}`）。呼ぶ前にアプリが終了していれば `app_not_running`（5）、待っている間にアプリが終了すれば `app_exited`（5。メッセージは "the application exited while waiting for a log entry"、`details` は `exit_code`、`signal`、`stderr_tail`）、アプリが動いたまま Adapter が切断すれば `adapter_not_connected`（3）。切断は、アプリの終了より先に supervisor に届くことがあるので、`inspect` 系と同じく少し待って（`APP_GONE_GRACE`）アプリの終了を確かめてから区別する（Phase 2 §2.1 の切断の扱い）。どの場合も、すでに届いた項目は先に調べる。正規表現の照合は、セッションのロックの外で、前回の後に届いた項目の複製だけに行う。
- `wait log` が見るのは、バッファにまだある項目だけである。`--since` がバッファの先頭より古い場合や、1 回の待ちの間に 10,000 件を超える項目が届いた場合、すでに捨てられた項目に一致するものは見つからず、`inspect log` のような `missed` も返さない。ログが多いときは、`inspect log` の `missed` で確かめる（最終レビュー L4）。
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

- `inspect log` の判定の順序: セッション → ディスプレイの喪失（`display_lost`）→ 購読がエラーで失敗していれば `adapter_error`（メッセージは "the Debug Adapter returned an error: <メッセージ>"、`details` に JSON-RPC のエラー。失敗は接続を閉じるまで残り、閉じると購読の状態が消えてバッファが読める（`subscribed` は `false`）に戻る）→ このセッションで一度でも購読を送っていれば、バッファを返す（アプリや Adapter の状態によらない）→ 送っていなければ、アプリの状態（`app_not_running`）、Adapter の状態（`adapter_not_connected`、`version_mismatch`）、`Log.subscribe` の公開（`method_not_supported`）の順に、`inspect` と同じ誤りを返す。
- `wait log` も同じ判定で始め、バッファが使えるときだけ待つ。
- バッファは supervisor の共有の状態（メインのロックの下）にあり、Adapter のスレッドが 1 件ずつ O(1) で加えて条件変数で `wait log` を起こす。接続を閉じると購読の状態だけを消し、項目は残す。

### 7.4 エラー

| コマンド | 場面 | `error.code`（終了コード） |
| --- | --- | --- |
| すべて | 新しいメソッドを公開していない Adapter | `method_not_supported`（2） |
| `inspect frame` | Adapter の `-32000`（コールバックの失敗、大きさが範囲外、書き込みの失敗） | `adapter_error`（1） |
| `inspect frame` | 結果やファイルが §6.3 を満たさない | `adapter_error`（1）、`details.reason` は `invalid_frame` |
| `dispatch` | イベントの誤り（§7.1） | `usage`（2） |
| `dispatch` | アプリがイベントを扱わなかった（`-32000`） | `adapter_error`（1）、`details` は JSON-RPC のエラー（`data.index`）。それより前のイベントは渡し終えている |
| `dispatch` | 期限切れ（`timeout`、4） | Debug Protocol に取り消しはないので、Adapter が後で要求を読んでイベントを渡すことがある。`timeout` の後は、アプリの状態を確かめてから送り直す（二重に押さないため。最終レビュー L5） |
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
- `scryport_frame_rgba` は、`capture` のコールバックの中で 1 回だけ呼ぶ。`stride` は、ある行の先頭から下の行の先頭までのバイト数で、負でもよい（下から上に並ぶバッファでは、一番上の行の先頭と `-width*4` を渡す）。呼び出しの中でファイルを書き、成功なら 0、失敗（範囲外、`pixels` が `NULL`、`frame` が `NULL`、2 回目の呼び出し、書き込みの失敗）なら -1 を返す。2 回目の呼び出しは、1 回目に書いたファイルも消して要求を失敗させる。`pixels` は呼び出しの間だけ有効であればよい。コールバックが 0 を返しても、`scryport_frame_rgba` を呼ばなかったか失敗していれば、要求は失敗する。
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

- 意味は C に近いが、次の点が違う（最終レビュー D3）。`stride` の 0 は `width * 4` を意味する。負の行の間隔は使えない（Odin のスライスは、最初の行より上から始められない）。`stride` が `width * 4` 未満、または `pixels` が `(height - 1) × stride + width × 4` バイトに足りなければ、`false` を返し、要求は "the frame size is invalid" で失敗する。`pixels` が `nil` か空なら "the application failed to produce a frame" である。キャプチャのコールバックの外（`Frame_Builder` が有効でないとき）で呼ぶと、何も失敗させずに `false` を返す。2 回目の呼び出し、幅と高さの範囲外（"the frame size is invalid"、"the frame is too large"）、書き込みの失敗（"the frame could not be written: <理由>"）は C と同じである。`false` を返した `frame_rgba` は、コールバックが `true` を返しても要求を失敗させる。
- `Event` の `key` と `text` は、`Dispatch_Proc` の呼び出しの間だけ有効である（Adapter の一時的な領域にある）。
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

- `--adapter-ext` の echo は、フレームとして、ウィンドウ 0 の背景と 9×9 のマーカー（最後のクリックの位置。ウィンドウの外にはみ出す部分は切る）を、X に描いたものと同じ画素（アルファは 255）で作って渡す（`screenshot --window` と一致する）。生のフレームを書くときの失敗は、コールバックが画素を渡さない、画素の長さが合わない（"the application failed to produce a frame"）、大きさが範囲外（"the frame size is invalid"、"the frame is too large"）、ファイルを書けない（"the frame could not be written: <理由>"。既存のパスは `create_new`、モード 0600、`O_NOFOLLOW`、`O_CLOEXEC` で拒み、書き込みに失敗したらファイルを消す）で、C と同じ文面である。`frame-short@N`、`frame-missing@N` の N は `captureFrame` の要求だけを数える（形の誤った要求も数える）。
- `dispatch` で受けたイベントは、標準出力に `{"event":"dispatched","type":...,<そのイベントのフィールド>}` の行として出し、`pointer_down` は、ボタンの名前によらず X のボタンの押下と同じ扱い（マーカーの移動、ノードの判定、`node_click`。`button_press` の行は出さない）にする。すべての種類を扱う。受け取ったイベントは Adapter が `poll` で返し、アプリが処理する。
- ログとして、起動時（Adapter を作った直後）に `echo started`（info）、X のボタンの押下ごとに `button_press <ボタン> <ウィンドウ内の x> <y>`（info）、キーの押下ごとに `key_press 0x<keysym の 16 進>`（info）、`dispatch` のイベントごとに `dispatched <type>`（info）を渡す。`--adapter-log-burst` は `burst <i>`、`--adapter-log-rate` は `tick <ループのフレーム> <i>`（どちらも debug）である。Adapter が接続しなかった echo（scryport の外で起動した場合など）は、ログを毎フレーム捨て、たまり続けない。

### 9.2 C の検証用アプリ（`fixtures/c-adapter`）

`--ext` を付けると、次を公開する。付けなければ従来どおりである。

- `capture`: 自分のウィンドウを `XGetImage` で読み、RGBA8 にして `scryport_frame_rgba` で渡す（`screenshot --window` と一致する）。
- `dispatch`: `pointer_down`（左ボタン）は X のクリックと同じく `clicks` を数えて箱を選ぶ。`pointer_move`、`pointer_up` は扱う（何もしない）。`key_down` の `Escape` は選択を外す。それ以外（左以外のボタンの `pointer_down`、`text`、ほかのキー、`wheel`）は扱わない（エラーの経路を試すため）。選択を変えたら、`poll` の後に窓を描き直す。
- `log`: 起動時（`scryport_init` の後）に `started`、選択が変わるたびに `selected box-<i>` または `selection cleared` を渡す（すべて info）。
- `capture` が使う `XGetImage` は、ウィンドウの全体が画面の内側にあることを要する（画面が 640×480 のウィンドウより小さいと `BadMatch` になり、Xlib の既定のエラー処理でプログラムが終わる）。検証用アプリは画面が十分に大きい前提で、エラー処理を入れていない。アプリが自分の描画先を `XGetImage` で読む場合は、同じ制約を `c-adapter.md` に書く。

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
- `move`、`click`: `node`（文字列 → `--node`）を加え、`x`、`y` を必須から外す。`x` と `y` の片方だけを渡すと、何も実行せずに `usage`（`details.argument` は欠けたほう、メッセージは "missing required argument '<名前>'"）とする。位置引数は位置で CLI の引数列に変換するので、`y` だけが `x` として渡るのを防ぐためである。`x`、`y`、`node` のどれも渡さない呼び出しは MCP の側では拒否せず、CLI に渡して clap の `usage` にする（最終レビュー D9）。`node` を `x`、`y`、`window`（`scroll` では `at`、`window`）と同時に渡す呼び出しも CLI に渡し、CLI の `usage`（"the argument '--node <NODE>' cannot be used with: ..."）になる。`scroll`: `node` を加える。説明に、`node` があれば `x`、`y`、`window`（`scroll` では `at`、`window`）を使わないことを書く。
- `inspect_frame` が成功し、`image` が `false` でなければ、`screenshot` と同じ規則（[phase4.md](./phase4.md) §5.7）で PNG を画像として添える。
- `dispatch` の `events` は、MCP の側では「オブジェクトの配列」であることだけを検査し、中身は CLI が検査する（P4 §5.6 と同じ分担）。
- `session` と `timeout_ms` は従来どおりすべてのツールにある。

### 10.2 説明

ツールと引数の説明は短い英文とし、`node` が Debug Adapter のシーンのノードの ID であること、`dispatch` が X を通らないこと（ポインタもフォーカスも動かさない）、`inspect_log` が `logs`（アプリの標準出力と標準エラー）とは別であることを書く。

### 10.3 サーバーの指示

`server/discover` と `initialize` の `instructions` は変えない。

### 10.4 `scryport mcp --help`

`--session` と `--timeout` は全体のフラグ（`global`）なので、`mcp` のヘルプにも表示されていた。`mcp` に付けると `usage` になる（[phase4.md](./phase4.md) §2.1 I-24）ので、`mcp` のヘルプ（`scryport mcp --help`、`scryport help mcp`）には表示しない。表示するのは `--verbose` と `--help` だけである。引数としては従来どおり受け取り、I-24 の `usage` にする。`scryport --help` とほかのコマンドのヘルプは変えない。実現の方法は、`Mcp` のバリアントに手で書いた clap の `help_template`（説明、使い方、2 つのオプション）を付けることにした（最終レビュー D10）。`scryport help mcp` も同じテンプレートで表示する。ヘルプの文字列は結合テスト（`tests/mcp_shutdown.rs`）で確かめる。

### 10.5 取り消しと終了のテスト

- SIGKILL への切り替え: サーバーの猶予の時間を、定数 `KILL_GRACE`（20 秒）から、サーバーの値（`Server` の `kill_grace`。本番は `KILL_GRACE`）にする。`src/mcp/mod.rs` の単体テスト `a_call_that_ignores_sigterm_is_killed_after_the_grace` で、短い猶予（1 秒。当初は 300 ms だったが、負荷のかかった CI で 100 ms 後の確認が猶予を過ぎるのを避けるために広げた。最終レビュー L3）と、SIGTERM を無視する子プロセス（`SIG_IGN` にしてから `exec` した `sleep`）を使い、SIGTERM の後、猶予の間は子が生きていて（100 ms 後に `escalate()` を呼んでも SIGKILL の時刻が残る）、猶予の後に SIGKILL で終わることを確かめる。キャンセルの経路（`shut_down()`）をそのまま使う。猶予を変える環境変数、フラグ、cargo の feature は加えない（`#[cfg(test)]` のテストの中だけで値を変える）。本番の 20 秒の猶予そのものは、テストで通していない。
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

### 13.1 ローカルでの確認の結果（P5-A1〜P5-A12）

2026-12-12、本ブランチの作業ツリー（最終レビューの修正 L1〜L3 を含む）で `nix develop -c cargo test --workspace` を実行し、すべてのスイートが合格した（失敗 0。26 の `test result` の行がすべて ok）。`scryport` の単体テスト 299、`fixtures/echo` の単体テスト 43、`tests/adapter_frame_dispatch.rs` 6、`tests/adapter_log.rs` 8、`tests/c_adapter_ext.rs` 5、`tests/mcp_shutdown.rs` 2、`tests/node_input.rs` 9、`tests/mcp.rs` 10、`tests/c_adapter.rs` 3、Phase 1〜4 のほかのスイートは変更なしで合格した（`tests/adapter_session.rs` 9、`compare.rs` 17、`input.rs` 17、`inspect.rs` 13、`lifecycle.rs` 21、`robustness.rs` 10、`scenario.rs` 13、`scenario_safety.rs` 6、`scenario_visual.rs` 13、`visual_regression.rs` 2、`waits.rs` 8、`windows.rs` 14、`cli_basic.rs` 4、`echo_adapter.rs` 1）。raylib の 3 つのスイート（6 + 1 + 1）は、ここでは `#[ignore]` で実行していない。あわせて、各マイルストーンで `cargo fmt --all --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`nix flake check -L` が通った（最後の `nix flake check -L` は、最終レビューの修正の後に実行した）。

実行した主なコマンドと数:

- `nix develop -c make -C adapters/c clean check`（この文書の執筆時に再実行）: C の単体テスト 48（3225 の検査。小数点がコンマのロケールがないので、ロケールの検査 2 つは飛ばされる。Nix のサンドボックスでは 3726 の検査で、ロケールの検査も実行された。M5 の実行）、無効化した版の `scryport_off_test`（8 の検査）、C++17 のプログラム（`scryport-c 0.1.0`）。ASan と UBSan を付けたビルド（`BUILD=build-asan`）は 48 テストが通り、報告がなかった（M5 の実行）。
- `nix develop -c odin test adapters/odin/scryport -collection:scryport=adapters/odin -define:ODIN_TEST_FANCY=false`（再実行）: 38 のテスト（M7 で加えた 15 を含む）がすべて成功し、メモリの警告もなかった。`odin check ... -vet` は、Adapter ありとなし（`-define:SCRYPORT_ADAPTER=false`）で診断なし（M7 の実行）。`nix flake check -L` の `checks.odin-adapter` が同じ 38 のテストを実行した（M7 と最終レビューの修正の後の実行）。
- raylib の 3 つのスイート（M7 の実行。`nix build .#raylib-odin` と `.#raylib-odin-noadapter` の成果物に対して `cargo test --test raylib_odin --test raylib_adapter --test raylib_visual -- --ignored`）: `raylib_adapter` 6、`raylib_odin` 1、`raylib_visual` 1 が、変更なしで合格した。Odin Adapter を変えた後の実行である。`raylib-odin` ジョブの実際の結果は、ここでは確かめていない（§13.2）。
- `ci/container-test.sh`（ubuntu のコンテナ。M6 の実行）: `c_adapter_ext`（5 passed）を含む実行ファイルが `test result: ok` で、失敗はなかった。この実行は、最終レビューの修正（`handlers.rs` の変更）より前である。必須ジョブ `container` の実際の結果は §13.2 で確かめる。
- `git diff --name-status origin/main -- tests` は、追加（`tests/adapter_frame_dispatch.rs`、`adapter_log.rs`、`c_adapter_ext.rs`、`mcp_shutdown.rs`、`node_input.rs`、`p5_support/mod.rs`）と、`tests/mcp.rs` の変更（ツールの一覧と数の変更だけ）だけを示す。`git diff origin/main -- Cargo.lock` は空である。

- P5-A1: `tests/node_input.rs` の `input_at_the_centre_of_a_node_on_echo`（echo の `move`、`click`、`scroll` が `screen_bounds` の中心に入力し、`node_click` の座標、`node` の出力）、`old_forms_print_no_node`（`--node` なしの出力は変わらない）、`a_click_on_a_node_selects_it_in_the_c_fixture`（C の検証用アプリで箱が選ばれる）、`scenario_steps_take_node`、`mcp_tools_take_node`。`src/supervisor/handlers.rs` の単体テスト `node_target_is_the_floor_of_the_screen_bounds_centre`
- P5-A2: `tests/node_input.rs` の `nodes_that_cannot_take_input_fail_without_sending_any`（echo の `--adapter-odd-nodes`、存在しないノード。X のボタンのイベントがないことも確かめる）、`without_an_adapter_the_node_is_not_looked_up`、`a_hidden_scene_get_node_is_method_not_supported`、`node_combinations_are_usage_errors_before_any_session`。単体テスト `node_target_failures_have_the_codes_and_details_of_the_spec`、`node_target_saturates_a_centre_outside_the_i32_range`、`node_arg_excludes_coordinates`、`with_node_adds_to_existing_or_missing_details`
- P5-A3: `tests/adapter_frame_dispatch.rs` の `inspect_frame_equals_the_screenshot_of_the_window`（echo。`screenshot --window` と画素が一致する PNG、`frame`、`width`、`height`）、`a_broken_frame_is_an_invalid_frame_and_leaves_no_file`（`frame-short`、`frame-missing`。生のファイルが残らない）。`tests/c_adapter_ext.rs` の `inspect_frame_equals_the_screenshot_of_the_window`（C の検証用アプリ）。単体テスト `validate_frame` の 5 つ（受け入れ、大きさの範囲、形式とフレーム、通常のファイルと大きさ、シンボリックリンク）、`the_raw_frame_is_removed_when_dropped`、`sweeping_removes_only_frames_that_are_not_in_flight`、`an_invalid_frame_is_an_adapter_error_with_a_reason`。C の単体テストと Odin の単体テストが、大きさの上限とファイルの作り方（既存のファイルとシンボリックリンクに書かない）を確かめる
- P5-A4: `tests/adapter_log.rs` の `the_supervisor_subscribes_and_serves_the_buffer`（`--since`、`--level`、`--tail`、`truncated`、`last_seq`、`adapter.log` に `Log.entryAdded` がないこと）、`an_overflowing_adapter_queue_reports_what_it_dropped`（`--adapter-log-burst 1500` で、購読の前のログが届き、`dropped` が付く）、`the_buffer_is_bounded_and_missed_entries_are_counted`（`missed`）、`the_buffer_outlives_the_application`。`tests/c_adapter_ext.rs` の `the_adapter_logs_the_selection`。単体テスト（`src/supervisor/logbuf.rs` の 12 件と、`adapter.rs` の `entry_lines_are_not_written_to_adapter_log_but_the_rest_is`）
- P5-A5: `tests/adapter_log.rs` の `the_supervisor_subscribes_and_serves_the_buffer`（すでに届いた項目への一致、`timeout`）、`the_buffer_outlives_the_application`（アプリの終了後も読め、`wait log` が `app_not_running` / `app_exited`）、`a_disconnect_while_waiting_is_adapter_not_connected_and_the_buffer_stays`
- P5-A6: `tests/adapter_frame_dispatch.rs` の `dispatch_reaches_the_application_without_x`（echo の `dispatched` の行、X のボタンのイベントがない、誤ったイベントの `usage`、`data.index`）、`tests/c_adapter_ext.rs` の `dispatch_selects_without_x`。`src/cli/events.rs` の単体テスト 11 件。C の単体テスト（7 種類と 64 個、30 通りの不正な要求、最初の拒否で止まること）と Odin の単体テスト（`dispatch_event_*` の 3 つ）
- P5-A7: `tests/adapter_frame_dispatch.rs` の `an_adapter_without_the_methods_gives_method_not_supported`、`tests/adapter_log.rs` の `an_adapter_without_log_subscribe_and_other_notifications`（echo の `notify` の異常系の通知は無視される）、`tests/c_adapter_ext.rs` の `without_ext_the_new_methods_are_not_supported` と `the_ext_adapter_offers_nine_methods`。`tests/c_adapter.rs` は、`--ext` のない検証用アプリが 6 メソッドのままであることを、変更なしで確かめる
- P5-A8: 上の `make check` と ASan の数。`cargo build --workspace` が、C の検証用アプリを `-std=c11 -Wall -Wextra -Wpedantic -Werror` で、新しいヘッダとソースに対してビルドする。無効化したビルドの新しい関数は、`scryport_off_test` が確かめる。`nix flake check -L` の `checks.c-adapter`
- P5-A9: 上の `odin test` の 38 のテストと、`nix flake check -L` の `checks.odin-adapter`。`nix build .#raylib-odin-noadapter` が通り、raylib の 3 つのスイートが変更なしで合格した
- P5-A10: `src/mcp/tools.rs` の単体テスト `the_catalogue_matches_the_cli_command_tree_one_to_one`（30 個のツールの順序と、CLI の末端のコマンドとの 1 対 1）、`every_tool_translates_and_parses_back_through_clap`、`node_arguments_translate_and_parse_back_through_clap`、`a_node_with_coordinates_is_left_to_the_cli`。`tests/mcp.rs`（ツールの一覧と数の 30）、`tests/adapter_frame_dispatch.rs` の `the_mcp_tools_inspect_frame_and_dispatch`（`inspect_frame` の結果に PNG が画像として付く）、`tests/adapter_log.rs` の `the_mcp_tools_inspect_log_and_wait_log`、`tests/node_input.rs` の `mcp_tools_take_node`
- P5-A11: `tests/mcp_shutdown.rs` の `the_mcp_help_lists_only_its_own_flags`（`scryport mcp --help` と `scryport help mcp` に `--verbose` があり、`--session` と `--timeout` がない。`scryport --help` には両方ある）、`a_stdout_that_cannot_be_written_ends_the_server`。`src/mcp/mod.rs` の単体テスト `a_call_that_ignores_sigterm_is_killed_after_the_grace`、`a_cancelled_call_is_reaped_without_a_response`
- P5-A12: Phase 1〜4 のスイートは上のとおり変更なしで合格した。`tests/mcp.rs` の差分は、`TOOLS` の一覧（型、コメント、4 つの名前）と、3 か所のツールの数だけである。`Cargo.lock` の差分は空である

実装したが、テストで通していない経路:

- `Renderer.captureFrame` の書き込み中の `write()` と `close()` の失敗（C と Odin。テストが通すのは `open` の失敗と、書き込みに成功した後の削除）。C の単体テストの未送信のデータが 1 MiB を超える場合は、ソケットの送信バッファが約 7.8 MB より小さいことを前提にしている。
- Odin Adapter の新しいメソッド（`captureFrame`、`dispatchEvent`、`Log.subscribe`）を、実際の supervisor につないで通す自動テストはない。`fixtures/raylib-odin` は変えず（§3.2）、単体テストが内部の手続きから通す。文書（`odin-adapter.md` §5.1）のために、手で書いた Odin のプログラム（`odin build -vet`）を `scryport launch` で動かし、`inspect frame`、`dispatch`（拒否の `data.index` を含む）、`inspect log`、`wait log` が通ることを 1 度確かめた。これは手作業の確認で、CI では実行されない。
- MCP サーバーの本番の猶予 20 秒そのもの（テストは 1 秒の猶予を使う。§10.5）。
- C の検証用アプリの `capture` が画面より大きいウィンドウで `BadMatch` になる場合（I-34）。
- 期限切れの `inspect frame` の後に残る生のファイルの掃除は、単体テスト（`sweeping_removes_only_frames_that_are_not_in_flight`）と、最終レビューの修正のときの手動の確認（`--timeout 1` の呼び出しの後に `frames/` が空になること）で確かめた。結合テストにはない。

### 13.2 CI の結果と試行の記録（P5-A13〜P5-A15）

P5-A13 の結果（2026-12-12）:

- PR #9 の先頭 7d1eb1a（フェーズ 1〜10）に対する GitHub Actions の実行 48832632924 は成功した。この PR の CI の実行はこの 1 回だけで、PR の途中で失敗した実行はない。
- 必須ジョブ `test`（ジョブ 150150835817）は成功した。`nix flake check -L` が `checks.c-adapter` と `checks.odin-adapter` をビルドして検査した。
  - C の Adapter: `scryport_test: 48 tests passed (3726 checks)`（小数点がコンマのロケールの検査も実行された）、`scryport_cxx_test: ok (scryport-c 0.1.0)`、`make check: ok`。
  - Odin の Adapter: `Finished 38 tests in 3.27s. All tests were successful.`
  - `cargo test --workspace` は 26 の `test result: ok` の行で、FAILED はなかった。Phase 5 のスイートは `adapter_frame_dispatch` 6、`adapter_log` 8、`c_adapter_ext` 5、`mcp_shutdown` 2、`node_input` 9 が合格した（ほかに `mcp` 10、`c_adapter` 3）。raylib のスイートは、このジョブでは `#[ignore]` なので 0 件を実行し、`raylib-odin` ジョブが実行する。
- 必須ジョブ `container`（ジョブ 150150835541）は成功した。`ci/container-test.sh` が ubuntu のコンテナで 26 個のテスト実行ファイルを実行し、すべてが `test result: ok` で、FAILED はなかった。bin の単体テストは 299 合格で、Phase 5 のスイート（`node_input` 9、`adapter_log` 8、`c_adapter_ext` 5、`mcp_shutdown` 2、`adapter_frame_dispatch` 6）を含んでいた。
- 任意ジョブ `raylib-odin`（`continue-on-error`、ジョブ 150150834975）は成功した。`continue-on-error` なので結論だけでは何も証明しないため、ログの実際のテスト結果を読んだ。`raylib_adapter` 6 passed（13.06 秒）、`raylib_odin` 1 passed、`raylib_visual` 1 passed で、失敗は 0 だった。これは、最終レビューの修正（フェーズ 9 の `handlers.rs`）を含む最初の CI の実行である。フェーズ 7 と 8 のローカルとコンテナの実行は、この修正より前だった。
- P5-A13 は満たした。この文書を書いた後のコミットで走る CI は、ここには記録しない（PR の説明に記す）。

P5-A14 の結果（2026-12-12）:

- クライアントは Claude Code 2.1.332（`claude --version`）。使い捨ての設定ディレクトリ（`CLAUDE_CONFIG_DIR`）を使ったので、利用者自身の設定は変えていない。モデルの呼び出しはしていない（トークンは使っていない）。
- サーバーは、最終の作業ツリー（7d1eb1a。`scryport version` は 0.1.0、プロトコル 1）の `scryport --verbose mcp`。`claude mcp add -s user scryport -- <ラッパー>` で登録した。ラッパーは、サーバーの標準エラーをログに追記し、標準出力を `tee` で記録した（サーバーの実際の応答を残すため）。
- `claude mcp get scryport` は `Status: ✔ Connected` と報告した。
- サーバーのログ（全体）は、`request server/discover`（版 2026-07-28）、`request tools/list`（版 2026-07-28）、`stdin closed`、`all calls ended, exiting` の 4 行だった。クライアントは版 2026-07-28 で `server/discover` の後に `tools/list` を送り、その後に標準入力を閉じ、サーバーは呼び出しがすべて終わってから終了した。旧版の `initialize` は、このクライアントでは使われなかった（Phase 4 と同じ）。
- クライアント自身の `tools/list` への応答（標準出力の記録）は、30 個のツールを次の順で含んでいた。launch status sessions stop logs windows resize screenshot move click drag scroll key type dispatch wait_window wait_stable wait_exit wait_adapter wait_frames wait_log inspect_state inspect_tree inspect_node inspect_metrics inspect_frame inspect_log compare test version。`dispatch`、`wait_log`、`inspect_frame`、`inspect_log` があり、`click`、`move`、`scroll` の入力スキーマに `node` のプロパティがあった。`tools/list` はクライアントが送ったので、手で送り直す必要はなかった。
- P5-A14 は満たした。

P5-A15 の試行結果（2026-12-12）:

条件:

- クライアントは Claude Code 2.1.332。実際に使われたモデルは claude-sonnet-5-5（JSON 出力の `modelUsage`）。利用者の承認を得て、利用者のアカウントのトークンで実行した。
- `nix develop` の中（Xvfb を PATH に置くため）で、リポジトリの外の空のディレクトリから `claude -p --no-session-persistence --strict-mcp-config --mcp-config <設定> --allowedTools 'mcp__scryport__*' --output-format json --model sonnet --max-budget-usd 1` を実行した。`--max-budget-usd 1` は安全のための上限で、試行はこれに達しなかった。
- サーバーは 7d1eb1a からビルドした `scryport --verbose mcp`（`sh -c 'exec .../target/debug/scryport --verbose mcp 2>>ログ'`。標準エラーをログに追記）。
- エージェントは手順書を読まなかった。頼りにできたのは MCP ツールの説明だけである。
- 課題: 「scryport の MCP ツールだけで、スクリーンショットを撮らず見ずに、`scryport-c-fixture` を引数 `--ext` で 800x600 のディスプレイにセッション `trial` で起動し、ラベル `blue` の箱を、座標を計算せずにシーンのノードを指定して選択し、アプリケーション自身の状態とアプリケーション自身のログの両方で選択されたことを確かめ、セッションを止め、選択されたノードの id と根拠を報告し、ツールや説明で困ったことを挙げる」。
- 利用者の会話の記録のディレクトリ: `--no-session-persistence` を使った。実行の前には、作業ディレクトリに対応する `~/.claude/projects` のディレクトリはなかった。実行の後には 1 つ作られたが、中身は空の `memory/` ディレクトリだけで、会話の記録（transcript）はなかった。削除せずに残した。

| 項目 | 結果 |
| --- | --- |
| 成否 | 成功。選択されたノードは `box-2`（ラベル `blue`）。`inspect_state` が `selected: null, clicks: 0` から `selected: "box-2", clicks: 1` に変わった。`inspect_log` と `wait_log --since=1` で、ログの項目 seq 2 `selected box-2`（フレーム 285）が得られた。`inspect_node box-2` が `selected: true` を示した。セッションは止めた |
| クライアントが使った MCP の版 | 2026-07-28（サーバーのログで、`server/discover`、`tools/list`、`tools/call` の順） |
| tools/call（順に 10 回） | `launch`（`--width=800 --height=600 -- <fixture> --ext`）、`wait_adapter`、`inspect_tree`、`inspect_state`、`inspect_log`、`click --node=box-2`、`wait_log --since=1`、`inspect_state`、`inspect_node box-2`、`stop`。すべて終了コード 0 |
| 計算した座標 | なし。`click(node="box-2")` で指定した |
| 画像の閲覧 | 0（スクリーンショットも `inspect_frame` も使っていない） |
| トークン（JSON 出力の `usage`） | 入力 18、キャッシュ作成 21,011、キャッシュ読み取り 257,256、出力 2,084（うち思考 368）、合計 280,369 |
| 費用 | 0.1306456 USD（`total_cost_usd`）。Phase 4 の試行は 0.118 USD |
| 所要時間 | 21.6 秒（`duration_ms` 21,623、API 21,069 ms）。開始から終了までの実時間は 23 秒 |
| エージェントのターン数 | 12（`num_turns`） |
| 再試行、エラー | なし。`is_error` は false、`permission_denials` は空、標準エラーへの出力もなかった |

手順:

- 1 回の `claude -p` の実行である。エージェントは `launch` の後に `wait_adapter` を呼び、`inspect_tree` でノードを取り、`inspect_state` と `inspect_log` で初期の状態とログを確かめ、`click` に `node` を渡して `box-2` を選択し、`wait_log`（`since` 1）でログの項目を待ち、`inspect_state` と `inspect_node` で選択を確かめ、`stop` で止めた。

所見:

- P5-A15 は満たした。手順書を読まないエージェントが、ツールの説明だけを頼りに、画像を見ず座標も計算せずに、ノードを指定して箱を選択し、アプリケーションの状態とログの両方で確かめ、セッションを残さなかった。
- 試行は 1 回だけで、モデルは 1 つ（claude-sonnet-5-5）である。`dispatch` と `inspect_frame` は、この課題では使われなかった。旧版の `initialize` も使われていない。
- エージェントが挙げた困りごとと、対応は次のとおり。
  1. ツールの定義が最初は読み込まれておらず、`ToolSearch` を 1 回呼んで取得した。エージェント自身が、これは環境の動作で scryport のものではないと述べた。対応なし。
  2. `launch` がウィンドウが見えた時点で返り、Adapter の接続を待たないので、`wait_adapter` が別に要った。ただしエージェントは、説明がこれを明確に述べていると評価した（Phase 4 の試行を受けた修正が効いた）。対応なし。
  3. `click` は位置を返すが、`ok: true` はアプリケーションが反応したことを示さないので、反応は別に確かめた。これは正しい（`click` は X に入力を送り、アプリケーションの処理を待たない。`src/supervisor/handlers.rs` の `click`、`move_cmd`、`scroll`）。`move`、`click`、`scroll` の説明に、`ok` は入力をディスプレイに送ったことを示すだけで、アプリケーションが処理したことは示さないこと、効果は `inspect_state`、`wait_log` かスクリーンショットで確かめることを加えた（`src/mcp/tools.rs`、`doc/mcp.md` §4）。
  4. `node` を `x`、`y`、`window` と組み合わせられないという規則が説明の文面にだけあり、パラメーターのスキーマは何も必須にせず、規則を検査しない。実行時には、CLI も supervisor も組み合わせを `usage` で拒む（I-7）ので、誤った入力は拒否される。スキーマの変更は、`src/mcp/tools.rs` では説明の文字列だけを変える（名前、スキーマ、順序、動作は変えない）という方針の外なので、この PR では変えない。`move` と `click` の説明を「`x` と `y`、または `node`」の二者択一として読めるように改めた。後続の課題: 入力スキーマで `node` と `x`、`y` の二者択一を表す（たとえば `oneOf`）。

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
| MCP の入力スキーマでの `node` と `x`、`y` の二者択一（P5-A15 の所見 4） | 今は説明の文字列と実行時の `usage` で扱う。スキーマ（たとえば `oneOf`）で表すかは、スキーマの変更として検討する |
