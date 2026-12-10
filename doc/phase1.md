# scryport Phase 1 — Desktop Harness 仕様

> Status: Draft
>
> [init-plan.md](./init-plan.md) の Phase 1（外部操作レイヤー）を実装可能な粒度まで具体化する。
> 「暫定」と記した値は実装中の検証結果で見直してよい。

## 1. 到達目標

対象アプリケーションを一切変更せずに、AI コーディングエージェントが CLI だけで次の一連の作業を完了できること。

1. 独立した仮想ディスプレイ上でアプリケーションを起動する。
2. ウィンドウの出現を待ち、スクリーンショットを取得する。
3. マウス・キーボード操作を行い、結果の画面を再度取得する。
4. アプリケーションのログと終了状態を確認する。
5. セッションを停止し、プロセスと一時ファイルを残さない。

GPU もホストのディスプレイもない Linux 環境（Docker コンテナ、CI）で動作することを必須条件とする。

## 2. 決定事項

| # | 項目 | 決定 |
| --- | --- | --- |
| D1 | 名称 | プロジェクト名・バイナリ名とも `scryport`。環境変数は `SCRYPORT_*`、crate 名も `scryport` |
| D2 | Phase 1 の範囲 | Desktop Harness のみ。Debug Adapter は Phase 2。ただし `launch` がソケットパスを環境変数で渡す口だけ用意する（§6.2） |
| D3 | セッション維持 | セッションごとに常駐 supervisor プロセスを起動し、CLI は Unix Domain Socket 経由で指示する |
| D4 | 入力・画面取得の実装 | Rust から X11 プロトコルを直接操作する。xdotool や ImageMagick は使わない |
| D5 | ウィンドウマネージャ | 起動しない。位置・サイズ・フォーカスは supervisor が直接制御する（§8） |
| D6 | 出力形式 | 全コマンドが stdout に JSON を 1 つ出力する。人間向け表示は Phase 1 では提供しない |
| D7 | 検証用アプリ | Rust 製の最小 X11 アプリ（結合テスト用）と、Odin + raylib のサンプル（OpenGL 経路の確認用）の 2 つ |
| D8 | 文字入力 | `type` は印字可能な ASCII のみ。それ以外は明示的なエラー |
| D9 | 既定の画面 | 1280×800、色深度 24、96 DPI、US 配列（暫定） |
| D10 | 座標系 | スクリーン左上を原点とするピクセル座標。スクリーンショットと 1:1 で対応させ、縮小はしない |
| D11 | 実装言語 | Rust。X11 ライブラリの成熟度、将来の Wayland 対応、Adapter の C ABI 化を見据えて選定した |

## 3. スコープ

### 3.1 含むもの

- セッション管理: 起動、状態取得、一覧、停止、異常終了時の後始末、アイドル時の自動回収
- 仮想ディスプレイ: Xvfb の起動と設定の固定
- プロセス管理: 対象アプリの起動、stdout / stderr の保持、終了コードの取得
- 画面取得: ディスプレイ全体またはウィンドウ単位の PNG
- 入力: マウス移動、クリック、ドラッグ、スクロール、キー、文字列入力
- ウィンドウ: 一覧、リサイズ
- 待機: ウィンドウ出現、画面の安定、アプリの終了
- エージェント向け利用手順書

### 3.2 含まないもの

Debug Adapter とプロトコル、MCP サーバー、画像差分と回帰テスト、Wayland、他 OS、GPU アクセラレーション、Vulkan の動作保証、ウィンドウマネージャ、Unicode 入力と IME、スクリーンショットの縮小、録画、クリップボード、1 セッション内の複数アプリ、マルチモニタ。

## 4. アーキテクチャ

```mermaid
flowchart LR
    Agent[AI Agent] -->|exec| CLI[scryport CLI]
    CLI -->|JSON / Unix Domain Socket| Sup[supervisor]
    Sup -->|起動・停止| Xvfb
    Sup -->|起動・停止・stdout/stderr| App[Target App]
    Sup -->|X11: XTEST / GetImage / イベント| Xvfb
    App -->|X11 / GLX| Xvfb
```

- CLI は状態を持たない。引数を検証し、supervisor に要求を送り、結果の JSON を出力して終了する。
- supervisor は CLI と同じバイナリの内部サブコマンドとして動く。`launch` が端末から切り離して起動する。
- supervisor は Xvfb と対象アプリの親プロセスであり、X11 接続を 1 本保持し続ける。
- CLI と supervisor の間のプロトコルは内部仕様とし、互換性を保証しない。接続時にバージョンを照合し、不一致なら `version_mismatch` を返す。
- supervisor は非同期ランタイムを使わず、スレッドで実装する（暫定）。同時接続は少数であり、プロセス制御の挙動をスレッド単位で把握しやすくするためである。

### 4.1 リポジトリ構成

```
Cargo.toml             ルートパッケージ兼 workspace（lint レベルは [workspace.lints]）
clippy.toml            規約の機械検査（disallowed-methods）
src/main.rs            エントリポイント
src/cli/               コマンド定義、出力、エラー
src/session/           セッションディレクトリ、発見、stale の掃除
src/supervisor/        ライフサイクル、プロセス管理、要求の処理
src/x11/               接続、入力、画面取得、ウィンドウ追跡、キーマップ
tests/                 結合テスト
ci/                    コンテナでの結合テスト
fixtures/echo/         Rust 製 X11 検証アプリ（workspace メンバー）
fixtures/raylib-odin/  Odin + raylib サンプル
doc/                   仕様。agent-guide.md はエージェント向け利用手順書
.github/workflows/     CI（Nix）
flake.nix              開発環境、ビルド、検査
```

### 4.2 依存

| 種別 | 内容 |
| --- | --- |
| 実行時 | `Xvfb`（および Xvfb が必要とする `xkbcomp` とキーボード定義）。対象アプリが OpenGL を使う場合は Mesa のソフトウェアレンダラ |
| ビルド時 | Rust（stable）、X11 プロトコルライブラリ `x11rb`（C ライブラリに依存しない純 Rust の接続を使う。XTEST での入力は S3 で確認する） |
| 開発環境 | Nix flakes で Rust、Xvfb、Mesa、Odin、raylib を提供する |

`Xvfb` が見つからない場合は `dependency_missing` を返し、ヒントに導入方法を示す。

### 4.3 静的検査

lint のレベルはルートの `Cargo.toml` の `[workspace.lints]` に、パスで指定する規則は `clippy.toml` に置く。CI は clippy を `-D warnings` で実行する。規約の例外は `#[expect(..., reason = "...")]` で、できるだけ狭い範囲（文または関数）に付ける。

| 規約 | 根拠 | 検査 |
| --- | --- | --- |
| stdout は JSON 1 行のみ | D6, §7.1 | `disallowed-methods` の `std::io::stdout`、`print_stdout`。書き込み箇所は `cli::output::write_line` のみ（Phase 4 で `mcp` の例外を加えた。[phase4.md](./phase4.md) §8.3） |
| stderr は `--verbose` 時のみ | §7.1 | `print_stderr`、`dbg_macro`、`disallowed-methods` の `std::io::stderr`。書き込み箇所は `cli::output::verbose` と、supervisor の `supervisor::diag`（`supervisor.log`）のみ |
| 終了は `main` のみ | §7.1, §7.2 | `disallowed-methods` の `std::process::exit` |
| X11 接続はセッションのディスプレイに cookie 付きで行う | §6.1, A10 | `disallowed-methods` の `x11rb::connect`、`RustConnection::connect`（代わりに `x11::conn::connect` を使う） |
| 子プロセスの起動箇所 | §5.4 | `disallowed-methods` の `std::process::Command::spawn`（メインスレッドからの起動自体はレビューで確認する）（Phase 4 で `mcp` の例外を加えた。[phase4.md](./phase4.md) §8.3） |
| `unsafe` ブロックには `SAFETY` コメントを付ける | — | `undocumented_unsafe_blocks` |
| Rust の書式 | — | rustfmt（`checks.fmt`、`cargo fmt --check`） |
| Nix の書式（flake の formatter は nixfmt） | — | `checks.nixfmt` |
| GitHub Actions のワークフロー | — | `checks.actionlint`（`run:` は shellcheck でも検査） |
| `ci/` のシェルスクリプト | — | `checks.shellcheck` |

CI の `nix flake check -L` はこれらの flake の検査をすべて実行する。

## 5. セッション

### 5.1 識別

- セッションは名前で識別する。既定の名前は `default`。
- `--session <name>` または環境変数 `SCRYPORT_SESSION` で指定する。フラグが優先する。
- 同名のセッションが存在する状態で `launch` すると `session_exists` を返す。`launch --replace` は既存セッションを停止してから起動する。

### 5.2 セッションディレクトリ

`$XDG_RUNTIME_DIR/scryport/<name>/` に置く。`XDG_RUNTIME_DIR` がなければ `/tmp/scryport-<uid>/<name>/` を使う。親ディレクトリは 0700 とする。

| ファイル | 内容 |
| --- | --- |
| `ctl.sock` | CLI 用の制御ソケット（0600） |
| `session.json` | supervisor の PID と起動時刻、ディスプレイ番号、解像度、アプリのコマンド |
| `Xauthority` | このセッション専用の認証 cookie |
| `app.stdout.log` / `app.stderr.log` | 対象アプリの出力。各 16 MiB を上限とする（暫定） |
| `xvfb.log` / `supervisor.log` | 診断用 |
| `shots/` | 出力先を指定しなかったスクリーンショット |

### 5.3 ライフサイクル

```mermaid
stateDiagram-v2
    [*] --> starting: launch
    starting --> running: アプリ起動（既定ではウィンドウ出現まで待つ）
    starting --> [*]: 起動失敗（後始末して終了）
    running --> exited: アプリが終了
    running --> [*]: stop / アイドルタイムアウト
    exited --> [*]: stop / アイドルタイムアウト
```

- アプリが終了してもセッションは `exited` 状態で残る。エージェントが `status` と `logs` で終了コードと出力を確認できるようにするためである。
- `exited` 状態で入力、画面取得、待機（`wait exit` を除く）を要求すると `app_not_running` を返す。`status`、`logs`、`windows`、`wait exit`、`stop` は使える。エラーには終了コードと stderr の末尾を含める。
- CLI からの要求が 30 分（暫定）ないセッションは、supervisor が自ら停止する。`launch --idle-timeout <秒>` で変更でき、0 で無効になる。
- Xvfb が異常終了した場合、supervisor はアプリを停止して `display_lost` を記録し、終了する。

### 5.4 後始末

- 対象アプリは独立したプロセスグループで起動する。停止時はグループに SIGTERM を送り、3 秒（暫定）待って残っていれば SIGKILL を送る。
- その後 Xvfb を停止し、セッションディレクトリを削除する。
- supervisor が強制終了された場合に備え、子プロセスには親の終了で SIGKILL が届く設定（`PR_SET_PDEATHSIG`）を付ける。この設定は子を起動したスレッドの終了で発火するため、子の起動は supervisor の存続中ずっと生きているスレッドから行う。（子を起動できる箇所は §4.3 で検査）
- CLI は実行のたびに、supervisor が存在しないセッションディレクトリ（stale）を検出して掃除する。PID の再利用による誤判定を避けるため、PID と起動時刻の両方で照合する。
- 制限: プロセスグループから離脱する孫プロセスは回収できない。必要になれば cgroup の利用を検討する。

## 6. 実行環境の固定

### 6.1 Xvfb

次の方針で起動する。

| 設定 | 値 | 理由 |
| --- | --- | --- |
| ディスプレイ番号 | `-displayfd` で Xvfb に選ばせる | 並列セッション間の競合を避ける |
| ソケットディレクトリ | 起動前に `/tmp/.X11-unix` がなければ、モード 01777 で作成しておく | `/tmp/.X11-unix` のない環境（新しいコンテナ等）で複数の Xvfb が同時に起動すると、ディレクトリ作成に失敗した Xvfb が、他のセッションのソケットファイルを削除することがある |
| スクリーン | `-screen 0 <W>x<H>x24`、`-dpi 96` | 再現性 |
| ネットワーク | `-nolisten tcp` | ローカル限定 |
| 認証 | `-auth <session>/Xauthority` | 同一ホストの他ユーザーからの接続を防ぐ |
| リセット | `-noreset` | 最後のクライアント切断でサーバーが初期化されるのを防ぐ |

### 6.2 対象アプリに渡す環境変数

親の環境を引き継いだ上で、次を上書きする。`launch --env KEY=VALUE` でさらに追加・上書きできる。

| 変数 | 値 | 目的 |
| --- | --- | --- |
| `DISPLAY`、`XAUTHORITY` | セッションの値 | 仮想ディスプレイへの接続 |
| `WAYLAND_DISPLAY`、`WAYLAND_SOCKET` | 削除 | ホストの Wayland に窓が出るのを防ぐ |
| `XDG_SESSION_TYPE` | `x11` | 同上（GLFW などの判定用） |
| `SDL_VIDEODRIVER`、`SDL_VIDEO_DRIVER` | `x11` | SDL2 / SDL3 |
| `GDK_BACKEND` | `x11` | GTK |
| `QT_QPA_PLATFORM` | `xcb` | Qt |
| `LIBGL_ALWAYS_SOFTWARE` | `1` | Mesa のソフトウェア描画を強制 |
| `SCRYPORT_SESSION`、`SCRYPORT_SESSION_DIR` | セッション名とディレクトリ | アプリ側からの参照用 |
| `SCRYPORT_DEBUG_SOCKET` | `<session>/debug.sock` | Phase 2 の Debug Adapter 用に予約。Phase 1 では誰も接続しない |

ロケールは Phase 1 では固定せず、親の値を引き継ぐ。

## 7. CLI 仕様

### 7.1 共通規約

- stdout には JSON オブジェクトを 1 つだけ出力する。成功時も失敗時も同じである。（§4.3 で検査）
  - `mcp` だけは、JSON-RPC のメッセージを 1 行ずつ stdout に書く（[phase4.md](./phase4.md) §5.2）。
- stderr には通常何も出力しない。`--verbose` を付けたときだけ診断ログを出す。（§4.3 で検査）
- 時間の単位はすべてミリ秒とする（`--idle-timeout` のみ秒）。
- すべてのコマンドが `--timeout <ms>` を受け付ける。既定は `launch` と `wait` が 10000、その他が 5000。期限を過ぎたら必ず `timeout` を返して終了する。`launch` が期限を過ぎた場合はセッションを残さない。
- 座標が画面外の場合は、入力を送らずに `out_of_bounds` を返す。

成功時:

```json
{"ok": true, "session": "default", "display": ":99", "pid": 12345, "window": {"id": "0x400001", "x": 0, "y": 0, "width": 800, "height": 600}}
```

失敗時:

```json
{"ok": false, "error": {"code": "app_exited", "message": "application exited before a window appeared", "hint": "check the log with: scryport logs", "details": {"exit_code": 1, "stderr_tail": "..."}}}
```

### 7.2 終了コード

| コード | 意味 | 対応する `error.code` |
| --- | --- | --- |
| 0 | 成功 | — |
| 1 | 実行時エラー | `dependency_missing`、`display_start_failed`、`display_lost`、`app_start_failed`、`window_not_found`、`version_mismatch`、`internal` |
| 2 | 使い方の誤り | `usage`、`out_of_bounds`、`unknown_key`、`unsupported_character` |
| 3 | セッション状態の不整合 | `session_not_found`、`session_exists` |
| 4 | タイムアウト | `timeout` |
| 5 | アプリが動いていない | `app_exited`、`app_not_running` |

細かい分岐は `error.code` で行う。終了コードは、Phase 3 で検証の不一致を表す 6 を加えた（[phase3.md](./phase3.md) §7.4）ほかは増やさない。Phase 4 でエラーコード `interrupted`（終了コード 1）を加え、中断された `test` は受け取ったシグナルで終了する（[phase4.md](./phase4.md) §7.1、§8.2）。

### 7.3 コマンド一覧

| コマンド | 機能 |
| --- | --- |
| `launch [flags] -- <command> [args...]` | セッションを作り、アプリを起動する |
| `status` | セッションとアプリの状態、終了コード、ログのパスを返す |
| `sessions` | 存在するセッションの一覧を返す |
| `stop [--all]` | セッションを停止して後始末する |
| `logs [--stream stdout\|stderr] [--tail N]` | アプリ出力の末尾を返す（既定は各 50 行） |
| `windows` | トップレベルウィンドウの一覧を返す |
| `resize <width> <height> [--window ID]` | ウィンドウのサイズを変更する |
| `screenshot [--output PATH] [--window ID]` | PNG を保存し、パスと寸法を返す |
| `move <x> <y>` | ポインタを移動する |
| `click <x> <y> [--button left\|middle\|right] [--count N] [--hold-ms N]` | クリックする |
| `drag <x1> <y1> <x2> <y2> [--button ...] [--duration-ms N]` | ドラッグする |
| `scroll <up\|down\|left\|right> [--count N] [--at X,Y]` | スクロールする |
| `key <combo> [--hold-ms N]` | キーを押す |
| `type <text>` | 文字列を入力する |
| `wait window [--title REGEX]` | ウィンドウの出現を待つ |
| `wait stable [--quiet-ms N] [--window ID]` | 画面の変化が止まるのを待つ |
| `wait exit` | アプリの終了を待ち、終了コードを返す |
| `version` | バージョンを返す |

`scroll --window` は `--at` と併せて指定する（単独は `usage`）。

`launch` のフラグ: `--session`、`--replace`、`--width`、`--height`、`--env KEY=VALUE`、`--cwd`、`--no-wait`、`--idle-timeout`、`--timeout`。

`launch` は既定で最初のウィンドウが出現するまで待つ。ウィンドウが出る前にアプリが終了した場合は `app_exited` を返し、セッションは残さない。`--no-wait` を付けると、アプリのプロセスを起動した時点で返る。

### 7.4 使用例

```bash
scryport launch --width 1280 --height 800 -- ./app
scryport screenshot --output before.png
scryport click 400 300
scryport wait stable
scryport screenshot --output after.png
scryport key ctrl+s
scryport logs --tail 20
scryport stop
```

## 8. ウィンドウ・座標・フォーカス

### 8.1 ウィンドウ

- supervisor はルートウィンドウの構造変化イベントを購読し、トップレベルウィンドウの出現、消滅、移動、リサイズを追跡する。
- **メインウィンドウ**は、最初に表示された通常のトップレベルウィンドウとする。メニューやツールチップ（override-redirect）、InputOnly ウィンドウ、未表示のウィンドウ（GLFW や SDL が作る 1×1 の補助ウィンドウなど）は対象外。順序は MapNotify の到着順で決める。メインウィンドウが消えたら、次に古いものを選ぶ。
- supervisor はウィンドウの位置とサイズを勝手に変更しない。変更は `resize` による明示的な要求でのみ行う。
- `windows` は各ウィンドウの ID、タイトル、クラス、位置、サイズ、表示状態、フォーカスの有無、メインウィンドウかどうかを返す。ID は `"0x400001"` 形式の文字列とする。

### 8.2 座標

- 入力コマンドの座標は、スクリーン左上を原点とするピクセル座標である。
- ディスプレイ全体のスクリーンショットは、この座標と 1:1 で対応する。
- `screenshot --window ID` はウィンドウ領域を切り出す。結果の JSON に切り出し原点 `origin` を含め、スクリーン座標へ換算できるようにする。
- `move`、`click`、`drag`、`scroll --at` に `--window ID` を付けると、座標をそのウィンドウの左上からの相対値として解釈する。

### 8.3 フォーカス

ウィンドウマネージャがないため、supervisor が次の規則でキーボードフォーカスを設定する。

- メインウィンドウが表示されたら、そこにフォーカスを与える。
- `click` を実行したら、クリック位置にあるトップレベルウィンドウにフォーカスを移す。
- フォーカスを持つウィンドウが消えたら、メインウィンドウに戻す。

## 9. 入力

入力はすべて XTEST 拡張で発行する。アプリからは実デバイスの入力と区別できない。

### 9.1 保持時間

押下と解放を同時に送ると、入力状態をフレームごとに調べる方式のアプリ（raylib など）は押下を見逃す。このため押下と解放の間に保持時間を置く。

| 操作 | 既定の保持時間（暫定） |
| --- | --- |
| `click`、`key` | 50 ms。`--hold-ms` で変更可 |
| `type` | 1 文字あたり 10 ms、文字間 10 ms |

`type` は 1 文字に約 20 ms かかるため、既定の `--timeout 5000` では 250 文字程度が上限である。それ以上は `--timeout` を大きくするか、分割して実行する。時間内に終わらない場合は、押下中のキーをすべて解放してから `timeout` を返す。

`key w --hold-ms 500` のように長く指定すれば、押し続ける操作（カメラ移動など）にも使える。

### 9.2 マウス

- `click` は、移動、押下、保持、解放の順に発行する。`--count 2` でダブルクリックになる。
- `drag` は、始点への移動、押下、終点までの補間移動、解放の順に発行する。移動量からドラッグを判定するアプリのため、途中の座標を省略しない。既定の所要時間は 300 ms。
- `scroll` の単位はホイールのクリック数である。X11 のホイールはボタン 4〜7 の押下として伝わる離散入力であり、ピクセル単位の指定はできない。符号の解釈違いを避けるため、方向は `up` / `down` / `left` / `right` の語で指定する。

### 9.3 キーボード

- `key` の書式は `修飾キー+...+キー名` とする。例: `ctrl+s`、`shift+Tab`、`alt+F4`、`Return`。
- 修飾キーは `ctrl`、`shift`、`alt`、`super`（大文字小文字を区別しない）。
- キー名は X の keysym 名に従う（`Return`、`Escape`、`BackSpace`、`Left`、`F5`、`a` など）。別名として `enter`、`esc` を受け付ける。未知の名前は `unknown_key` を返す。
- キーコードは固定表を持たず、起動時にサーバーのキーマップを読んで keysym から逆引きする。
- `type` は印字可能な ASCII（0x20〜0x7E）のみを受け付ける。範囲外の文字が 1 つでも含まれる場合は、何も入力せずに `unsupported_character` を返す。改行とタブは `key Return`、`key Tab` を使う。

## 10. 画面取得

- ルートウィンドウの内容を取得し、PNG に変換する。アルファは不透明に固定する。
- `--output` を省略した場合は `<session>/shots/<連番>.png` に保存し、絶対パスを返す。このファイルは `stop` で削除される。残したい場合は `--output` を指定する。
- 結果の JSON には、パス、幅、高さ、切り出し原点を含める。

## 11. 待機

| コマンド | 完了条件 | 実装 |
| --- | --- | --- |
| `wait window` | 条件に合うトップレベルウィンドウが表示されている | ウィンドウ追跡の状態を参照 |
| `wait stable` | 画面が `--quiet-ms`（既定 300）の間変化しない | 一定間隔で画面を取得してハッシュを比較 |
| `wait exit` | アプリが終了した | プロセスの終了を待つ |

`wait stable` は、常にアニメーションしているアプリでは成立しない。この場合は `timeout` を返すので、エージェントは固定時間の待機（シェルの `sleep`）に切り替える。この使い分けは利用手順書に記載する。

## 12. 検証用アプリ

### 12.1 `fixtures/echo`（Rust、X11 直接）

結合テストの対象とする。本体と同じツールチェーンでビルドでき、描画が決定的であること。

- 受け取った入力イベントを、1 行 1 JSON で stdout に出力する。テストは `logs` でこれを検証する。
- 最後のクリック位置に矩形を描き、キー入力で背景色を変える。テストは画素の色でこれを検証する。
- 異常系を再現するフラグを持つ: ウィンドウ表示の遅延、起動直後のクラッシュ、指定した終了コードでの終了、連続アニメーション。

### 12.2 `fixtures/raylib-odin`（Odin + raylib）

OpenGL をソフトウェア描画する経路の確認に使う。初期ユースケースに近い構成とする。

- 3D の立方体とオービットカメラを表示する。
- マウスドラッグで回転、ホイールでズーム、キーで視点をリセットする。
- CI では Nix 環境の任意ジョブとし、「ウィンドウが出る」「画面が単色でない」「ドラッグで画面が変わる」の 3 点だけを確認する。

## 13. 受け入れ基準

| # | 基準 | 確認方法 |
| --- | --- | --- |
| A1 | GPU とホストディスプレイのないコンテナで、`launch` から `stop` までの全コマンドが動く | CI の結合テスト |
| A2 | `click`、`drag`、`scroll`、`key`、`type` が、指定どおりのイベントとしてアプリに届く | `fixtures/echo` のイベントログと照合 |
| A3 | スクリーンショットの画素位置と入力座標が一致する | クリック位置に描かれた矩形の画素を検査 |
| A4 | Odin + raylib のサンプルが描画され、入力に反応する | §12.2 の 3 点 |
| A5 | `stop` の後に、プロセス、ソケット、セッションディレクトリが残らない | 結合テスト |
| A6 | supervisor を強制終了しても子プロセスが残らず、次の CLI 実行で stale が掃除される | 結合テスト |
| A7 | アプリのクラッシュが `app_exited` / `app_not_running` として、終了コードと stderr 付きで報告される | 結合テスト |
| A8 | 2 つのセッションを並列に動かしても互いに干渉しない | 結合テスト |
| A9 | 全コマンドの出力が妥当な JSON であり、終了コードが §7.2 に従い、期限を超えて待ち続けない | 結合テスト |
| A10 | ホストに `DISPLAY` や `WAYLAND_DISPLAY` が設定されていても、ホスト側に窓が出ない | アプリに渡る環境変数の検査 |
| A11 | 利用手順書だけを読んだエージェントが、§1 の作業を完了できる | 実際のエージェントで試行 |

## 14. 実装順序

### M0 — 事前検証

仕様の前提を確かめる。結果によっては §2 の決定を見直す。

| # | 検証内容 | 影響する決定 |
| --- | --- | --- |
| S1 | Xvfb とソフトウェア描画で Odin + raylib のアプリが起動し、ルートウィンドウの取得で描画結果が得られるか | X11 を初期バックエンドとする前提 |
| S2 | ウィンドウマネージャなしで、GLFW と SDL のアプリにフォーカス、キー入力、リサイズが正しく届くか | D5 |
| S3 | `x11rb` で XTEST 入力と画面取得ができるか。保持時間は何 ms 必要か | D4、§9.1 |
| S4 | 非 root のコンテナで Xvfb が起動するか | A1 |

S1〜S3 は合格し、D4、D5、§9.1 の保持時間を確認した。S4 は CI のコンテナジョブで確認する。

### M1 — 骨格

Cargo workspace、Nix flake、出力規約とエラー体系、セッションディレクトリ、supervisor の起動と接続、`launch` / `status` / `sessions` / `stop` / `logs` / `version`。

### M2 — 画面取得とウィンドウ

`screenshot`、`windows`、`wait window`、`fixtures/echo`、結合テストの土台と CI。

### M3 — 入力

キーマップ、`move` / `click` / `drag` / `scroll` / `key` / `type`、フォーカス制御、A2 と A3 のテスト。

### M4 — 待機と堅牢性

`wait stable` / `wait exit`、`resize`、stale の掃除、アイドルタイムアウト、並列セッション、異常系のテスト（A5〜A9）。

### M5 — 仕上げ

`fixtures/raylib-odin`、エージェント向け利用手順書、A11 の試行。

## 15. 未決事項

| 項目 | 決める時期 |
| --- | --- |
| ライセンス | リポジトリ公開前 |
| 既存ツールとの比較と差別化（init-plan §12） | M0 と並行 |
| Vulkan（lavapipe）への対応 | S1 の結果を見て判断 |
| 保持時間、アイドルタイムアウト、ログ上限などの暫定値 | M3〜M4 の検証後 |
| 結合テストの CI を Nix で動かすか、通常のコンテナで動かすか | 決定済み: CI は Nix flake を使う GitHub Actions で実行し、非 root のコンテナジョブで A1 / S4 を確認する |
| 入力コマンドに「安定するまで待つ」オプションを付けるか | M4 以降、エージェントでの試行結果を見て判断 |
| ロケールの固定 | 決定済み: `launch` は親の値を引き継ぐ。`test` が起動するアプリは既定で `LC_ALL=C.UTF-8`、`TZ=UTC` とする（[phase3.md](./phase3.md) P3-D10） |
