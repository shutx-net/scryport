# scryport Phase 3 — Visual Testing 仕様

> Status: Draft
>
> [init-plan.md](./init-plan.md) の Phase 3（画像差分、操作シーケンス、回帰テスト、CI 連携）を実装可能な粒度まで具体化する。
> [phase1.md](./phase1.md) と [phase2.md](./phase2.md) の仕様と規約（出力形式、終了コード、期限、後始末、静的検査）を前提とし、本書で変更しない事項はそれらに従う。既存の仕様を変えるのは、終了コード 6 の追加（§7.4）と、`wait stable` へのマスクの追加（§7.1）だけである。
> M0 の事前検証で確定した値は、根拠（§13 の M0 の結果）とともに本文へ反映済みである。M1 から M4 の実装で決めたこと、仕様の文面から変えたことは §2.1 に記す。P3-A7、P3-A8（CI での合格）と P3-A9（利用手順書の試行）の結果は §12 に記録した。
> 決定事項・受け入れ基準・事前検証の番号は、Phase 1、Phase 2 と区別するため `P3-` を付ける。

## 1. 到達目標

AI コーディングエージェントと CI が、CLI だけで次の作業を完了できること。

1. 2 枚のスクリーンショットを比べ、違いの有無、異なる画素の数、異なる範囲を JSON で得る。画像を開いて見比べる必要はない。
2. 起動、入力、待機、検査、期待する画面の確認からなる操作シーケンスをファイル（シナリオ）に書き、1 回のコマンドで再生する。
3. 期待する画面（ベースライン）をシナリオから作成・更新し、以後の再生で画面の回帰を検出する。不一致のときは、実際の画面、期待する画面、差分画像が残る。
4. CI で回帰テストとして実行し、「期待と一致しない（回帰）」と「検証を実行できなかった（環境、ツール、アプリの異常）」を終了コードで区別する。

あわせて次を満たすこと。

- 同じ環境で同じシナリオを何度再生しても、同じ判定になる。M0 では、ローカルと GitHub Actions のランナー（CPU は 3 機種）とコンテナの 6 つの環境で、静止画面が画素単位で一致した（§9、§13）。
- 対象アプリの変更を必要としない。Debug Adapter を組み込んだアプリでは、内部状態もシナリオで確かめられる。
- 既存のコマンドの出力と終了コードは変えない。

## 2. 決定事項

| # | 項目 | 決定 |
| --- | --- | --- |
| P3-D1 | 範囲 | ロードマップの 4 項目（画像差分、操作シーケンス、回帰テスト、CI 連携）に限る。Phase 2 §13 で「Phase 3 以降」とした `click --node`、`Input.dispatchEvent`、`Renderer.captureFrame`、`Log.subscribe` は扱わない（§3.2） |
| P3-D2 | 実装の場所と依存 | 画像の比較とシナリオの実行は CLI のプロセスで行う。supervisor に加えるのは `wait stable` のマスクだけである。新しい crate は加えない。PNG の読み書きは既存の `png`、シナリオは既存の `serde_json` で扱うので、`Cargo.lock` と `flake.nix` は変わらない |
| P3-D3 | 比較の方式 | 両方の画像を RGBA8 に変換し、画素ごとに 4 チャネルの差の絶対値の最大値（delta）を求める。delta が `threshold` を超える画素を「異なる画素」とし、その数が `max_diff_pixels` 以下なら一致とする。寸法が違えば常に不一致とする。知覚的な色差やアンチエイリアスの検出は行わない。判定を説明しやすく、同一環境で画素が完全に一致するなら（P3-S1）不要だからである |
| P3-D4 | マスク | 比較から除く矩形。座標は画像の左上を原点とする画素単位で、書式は `inspect` の `screen_bounds` と同じ `{x, y, width, height}` である（CLI では `X,Y,W,H`）。`compare`、シナリオの `expect_screenshot`、`wait stable` で共通に使う |
| P3-D5 | 不一致の報告と終了コード | 不一致は `ok: false` のエラー（`image_mismatch` など）として返し、新しい終了コード 6 を割り当てる（§7.4）。Phase 1 §7.2 の「終了コードは増やさない」を、この 1 つに限って改める |
| P3-D6 | シナリオの形式 | JSON（UTF-8）のファイルとし、`"scenario": 1` で形式の版を示す。操作は既存の CLI の引数列をそのまま書く（`"run": ["click", "100", "100"]`）。新しい操作の文法を作らず、CLI と同じ引数解析を使う。YAML や TOML は新しい crate が要るので使わない |
| P3-D7 | シナリオとセッション | シナリオごとに専用のセッションを起動し、結果に関わらず最後に必ず停止する。既存のセッションには触れない。ステップは CLI のプロセスの中で順に実行し、ステップごとに `scryport` を起動しない |
| P3-D8 | 画面の確認 | `expect_screenshot` は、マスクの外が `stable_ms` の間変化しなくなるのを待ってから撮影し、ベースラインと比べる。一致しなければ、期限までこれを繰り返す。入力への反応が遅れて描かれる場合に、誤って不一致と判定しないためである |
| P3-D9 | ベースライン | PNG のファイルとし、シナリオと一緒にリポジトリへコミットすることを想定する。作成と更新は `--update-baselines` を付けたときだけ行う。ベースラインがなければ不一致とし、黙って作らない |
| P3-D10 | 実行環境の固定 | `test` が起動するアプリには、既定で `LC_ALL=C.UTF-8` と `TZ=UTC` を渡す（シナリオの `--env` で上書きできる）。`launch` の振る舞いは変えない（Phase 1 §6.2 のとおり親の値を引き継ぐ）。時刻、乱数、アニメーションはアプリが制御する。Mesa の設定は変えない（P3-S2 で、設定しなくても raylib の画面が全環境で一致したため。P3-S5） |
| P3-D11 | 文書 | `agent-guide.md` には `compare`、`test`、`wait stable --mask` の使い方を短く加える。シナリオ形式の全体と CI の手順は、英語の `doc/visual-testing.md` に書く。手順書を読むトークンを増やしすぎないためである（Phase 2 §11、P2-A9 の所見） |
| P3-D12 | 内部プロトコル | CLI ↔ supervisor の `PROTOCOL_VERSION` は 1 のまま上げない（`version` の `protocol` は 1 のまま）。`wait_stable` への `masks` 引数の追加は、省略すれば従来どおりに動く拡張である。パッケージの版も変えないので、Phase 2 のバイナリで起動したセッションにも新しい CLI は接続できる。その古い supervisor は `masks` を無視し、マスクなしの（より厳しい）判定をする。安定していないのに成功を返すことはなく、`timeout` になるだけである。`test` は常に自分で supervisor を起動するので、この影響を受けない |

### 2.1 実装中に確定した事項

以下は、仕様の文面が決めていなかったこと、または実装で文面と違う扱いにしたことである。本文の該当箇所も実装に合わせて直してある。

| # | 項目 | 決定 | 理由 |
| --- | --- | --- | --- |
| I-1 | 画像を読めないときの `details` | `usage` の `details` は `{path, reason}` とし、`reason` は `not_found`、`unreadable`、`decode`、`too_large` のいずれか。メッセージは `cannot use <path> as an image: ...`。`--diff` の親ディレクトリがない場合は `{path, reason: "no_such_directory"}` | 原因を機械的に区別できるようにする。PNG のデコードは `png` crate の既定の上限（内部バッファ 64 MiB）に従う |
| I-2 | マスクの値の検査 | `--mask` は `X,Y` が 0 以上、`W,H` が 1 以上で、いずれも `i32::MAX` 以下。値が `-` で始まっても clap の引数として受け取り（`allow_hyphen_values`）、不正値は `invalid mask` の `usage`（終了コード 2）になる。画像より大きいマスクや座標の大きいマスクも、整数のあふれなく切り詰めて扱う（`Rect::clip_to_size`。ハッシュと比較で共有） | `--mask -1,0,1,1` が読みにくい clap のエラーにならないようにする。ハッシュと比較でマスクの扱いを一致させる |
| I-3 | `compare` の結果 | `compare` はセッションを使わず、`SCRYPORT_SESSION` も見ない。寸法が違うときの `details` は `reason`、`expected`、`actual`、`expected_size`、`actual_size`、`diff`（`null`）の順。`--diff` は、一致と判定されても delta が 0 でない画素があれば書き、成功の `diff` にそのパスが入る。不一致のエラーの `diff` は、ファイルを書いた場合だけパスになる | §5.4 の条件（delta が 0 でない画素の有無）をそのまま実装した |
| I-4 | `max_delta` の例 | echo の (100, 100) のクリックの前後で、`max_delta` は 225（9×9 のマーカー、81 画素）。§7.2 と §7.3 の例の 226 を直した | 実測値 |
| I-5 | シナリオの検証の追加 | (a) `wait window --title` の正規表現がコンパイルできなければ、実行前に `usage`（Pointer は `/steps/<i>/run`）。(b) 1 つのステップに `run`、`expect_screenshot`、`sleep_ms` を 2 つ以上書けない。(c) `mask`、`threshold`、`max_diff_pixels`、`stable_ms`、`timeout_ms` は `expect_screenshot` のステップだけに、`expect` は `run` のステップだけに書ける（誤りの Pointer は `/steps/<i>/<キー>`）。(d) `note` は検査するが、保存も実行もしない。(e) `mask` の矩形に `x`、`y`、`width`、`height` 以外のキーがあれば、誤り（Pointer は `/steps/<i>/mask/<j>/<キー>`）。supervisor の `wait_stable` の `masks` は、同じ読み取りの関数を使うが、未知のキーを無視したままにする（CLI は 4 つのキーしか送らず、将来の CLI の拡張を古い supervisor が拒まないようにするため）。(f) `expect_screenshot` は `timeout_ms` が `stable_ms` より大きくなければ誤り（既定値を補ってから比べる。Pointer は `/steps/<i>/timeout_ms`）。静止した画面でも `stable_ms` の間の静止を `timeout_ms` の中で確かめられず、必ず `timeout` になるため（Phase 4 で `type`、`key`、`--pointer` の検査を加えた。[phase4.md](./phase4.md) §7.2） | すべての誤りを何かを起動する前に見つけるという保証（§6.4 の 1）と、打ち間違いを黙って無視しないという規則（§6.3）を保つ。`test` は `run_parsed` の正規表現の検査を通らないので、(a) が要る |
| I-6 | 既存のセッションへの配慮 | セッションの名前（`--session` か `test-<pid>-<n>`）のディレクトリがあり、`starting` か `live` なら、そのシナリオは `launch` の `session_exists` で `error` とし、`stop` は呼ばず、ログもコピーしない。停止とログのコピーは、`launch` が成功した後（と、`launch` の処理がパニックした後）だけ行う。`launch` は、失敗したときに自分で後始末をする（`src/cli/launch.rs` のどの失敗経路もセッションを残さない）ので、失敗した `launch` の後は停止しない。特に、確かめた後で別のプロセスが同じ名前のセッションを作った競合で `launch` が `session_exists` を返す場合、そのセッションは自分のものではなく、止めることも、ログをコピーすることもしない（パニックの後の所有は Phase 4 で改めた。[phase4.md](./phase4.md) §7.4） | 自分が起動していないセッション（`--session` に、動いている対話的なセッションを指定した場合など）を `test` が止めない（P3-D7） |
| I-7 | アーティファクトの安全規則 | §6.7 の目印の規則に加え、次の場合は何も消さずに `usage`（`details.path`）を返す。(a) `--baselines`、または解決した `expect_screenshot` のベースラインの場所（絶対パス、`--baselines` の下、シナリオのファイルの隣）が、アーティファクトのディレクトリの中にある。新しい空のディレクトリでも拒否する（次の実行で消えるため）。(b) 目印のあるアーティファクトのディレクトリの中に、実行するシナリオのファイルがある。パスの比較は、存在する最長の接頭辞をシンボリックリンクも含めて正規化し、その下の存在しない部分だけを字句で（`.` と `..` を）解決してから行う（シンボリックリンクの後の `..` は、リンク先の親を指す）。`launch` のプログラムと `--cwd` がアーティファクトのディレクトリの中にある場合は、検査の対象にしない（`launch` のプログラムと `--cwd` は Phase 4 で検査の対象にした。[phase4.md](./phase4.md) §7.3） | アーティファクトのディレクトリを空にする処理が、ベースラインやシナリオを消せないようにする。目印の規則だけでは防げない |
| I-8 | 全体の期限の扱い | 期限はシナリオの読み込みと検証、アーティファクトの準備の後に数え始める。残りが 1 ms 未満なら期限切れとみなす。シナリオを始める前なら、そのシナリオと後続を `skipped` にし、ステップの前なら、そのシナリオを `timeout` の `error` にする。`sleep_ms` が残りより長ければ、残りだけ眠って `timeout` にする。最上位の `timeout`（終了コード 4）は、合格しなかったシナリオが期限切れの状態で終わったか、`skipped` のシナリオがある場合に返す。合格しなかったシナリオが期限切れの状態で終わったときの扱いは I-22 による。停止は期限に関わらず 5000 ms で行う | §6.8 の文面を具体化した |
| I-9 | `test` の `--timeout` | 既定は 600000 ms（全体の期限）。`test` と `compare` は、`SCRYPORT_SESSION` と `default` からセッション名を決めない。`--help` の `--timeout` の説明に `test` の既定値（600000）を加えた | 全体の期限なので、1 つのコマンドの期限（5000、10000）では足りない |
| I-10 | 起動 | 起動の引数列は `launch --env LC_ALL=C.UTF-8 --env TZ=UTC <シナリオの launch>`。`Ctx` の期限は、`--timeout`（なければ 10000）と全体の残りの短い方。シナリオの `--env` が優先することを `TZ=Asia/Tokyo` で確かめた | P3-D10 |
| I-11 | ログのコピー | 合格しなかったシナリオでは、停止の前にセッションディレクトリの `*.log`（`app.stdout.log`、`app.stderr.log`、`supervisor.log`、`xvfb.log`、あれば `adapter.log`）をシナリオのアーティファクトのディレクトリへコピーする。停止だけが失敗したときも、コピーする。`launch` が失敗した場合（`app_start_failed` など）は、セッションがないのでログはない | |
| I-12 | `expect_screenshot` の 1 回の流れ | 1 回は、マスク付きの `wait_stable`（残り時間まで待つ）の後に撮影（画面全体、ウィンドウ指定なし、ポインタは動かさない）である。撮影の期限は、ステップの残り時間と 2000 ms の大きい方を、全体の残りで切り詰めた値とする（安定を確認した後の撮影を終わらせるため）。ステップの期限は `timeout_ms` と全体の残りの短い方である。安定を待って期限が来たとき、比べた撮影が 1 回以上あれば、最後の撮影の `image_mismatch` で終わり、なければ `timeout`（`error`）とする。ただし、期限が `timeout_ms` ではなく全体の期限で尽きていたときは、`image_mismatch` も `timeout`（`error`）に変わる（I-22） | §6.5 の 3 と 4 を具体化した。実測では、一致しないシナリオは `timeout_ms`（既定 5000 ms）まで繰り返してから `failed` になる |
| I-13 | 更新の実行 | `--update-baselines` では、`wait_stable` と撮影を 1 回ずつ行い、ベースラインがないか、ステップの条件で比べて一致しないときだけ書く。一致するベースラインのバイト列は変えない。PNG として読めないベースラインは `usage` とし、上書きしない。echo-basic で click の位置を変えて更新すると、`clicked.png` のほかに `key.png` も更新される（キー入力の後もマーカーが残るため）。書いたパスは、後のステップが失敗した場合も `updated` に入る。1 回の実行の中で同じベースラインを使う 2 つ目以降のステップは書かない（I-21） | 「一致したベースラインは書き換えない」（§6.5）の具体化。実測 |
| I-14 | 不一致のアーティファクト | `<i>-<stem>.actual.png`、`.expected.png`（ベースラインのバイト列の写し）、`.diff.png`（寸法が同じで、delta が 0 でない画素があるとき）。合格と更新では `.actual.png` を残さない。`baseline_missing` では `.actual.png` だけが残る。`failure.error.details` の順序は `reason`、`baseline`、`actual`、`expected`、`diff`、`width`、`height`、`diff_pixels`、`max_delta`、`bbox`、`threshold`、`max_diff_pixels`（寸法の違いでは `expected_size`、`actual_size`）。`baseline_missing` の `details` は `{reason, baseline, actual}` | §6.7 と §7.3 の具体化 |
| I-15 | 結果の JSON | `steps` は、開始したステップの数（失敗したステップを含む）で、`skipped` と起動の失敗では 0。`skipped` のシナリオのディレクトリは作らない。最上位のメッセージは `<failed> of <n> scenarios failed`、`<errors> of <n> scenarios could not be run to the end`、`the --timeout of <ms> ms for the whole run was reached (<skipped> of <n> scenarios were not run)`。ヒントは `report.json` とアーティファクトのディレクトリを示す。§7.3 の例の `hint` と `steps` を実装に合わせて直した | |
| I-16 | `expect` が合わないときのメッセージ | `expect did not hold: "<pointer>" is <actual> (expected <expected>)` | |
| I-17 | supervisor | `wait_stable` は常に `masks`（空の配列を含む）を送る。supervisor は省略、`null`、配列を受け付け、形が正しくないものは `usage` とする。ハッシュは、マスクがなければ従来と同じ（`hash_pixels` はマスクなしの `capture_hash` と一致する） | P3-D12 |
| I-18 | CI | 必須ジョブ（`test`、`container`）で `tests/visual_regression.rs`（echo-basic の合格と、変えたシナリオの失敗の 2 つ）を実行し、`raylib-odin` ジョブで、無視指定の `tests/raylib_visual.rs` を実行する。環境変数 `SCRYPORT_TEST_ARTIFACTS` を `target/scryport-artifacts` に設定し（コンテナにも渡す）、失敗したときに `actions/upload-artifact@v7` で `scryport-artifacts-test`、`scryport-artifacts-container`、`scryport-artifacts-raylib-odin` として保存する。ベースライン（`tests/visual/echo-basic/{initial,clicked,key}.png`、`tests/visual/raylib-select/{initial,selected}.png`）は、dev shell で、fixture のディレクトリを `PATH` の先頭に置いて作った | §10.2 の具体化。`PATH` だけを書き換えると Xvfb が見つからない（`dependency_missing`） |
| I-19 | 後始末 | M0 の測定用の探針（`tests/m0_repro.rs`、`ci/m0-container.sh`、`.github/workflows/m0-repro.yml`）は、結果を §13 に記録した後に削除した。いずれもリポジトリにコミットされたことはない | §13「測定用のコードと生データはリポジトリに含めない」 |
| I-20 | M0 の結果の記録 | §13 の「M0 の結果」の本文は、M0 の後の更新で本文に入っておらず、欠けていた。M5 で補った | |
| I-21 | 共有するベースライン（`baseline_conflict`） | `--update-baselines` の実行は、書いたか、一致を確かめたベースラインを、パス（`.`、`..`、シンボリックリンクを解決したもの）ごとに実行の間だけ覚える。同じベースラインを使う後のステップは、同じシナリオでも別のシナリオでも、書かずに、覚えている画像とそのステップの `threshold`、`max_diff_pixels`、`mask` で比べる。一致すれば合格（`updated` に入れない）。一致しなければ `image_mismatch` で失敗とし、`details.reason` は `baseline_conflict`、`details.set_by` は先にそのベースラインを決めたステップの `{scenario, step}` とする。それ以外の `details`（`baseline`、`actual`、`expected`、`diff`、測定値）と、`.actual.png`、`.expected.png`、`.diff.png` は通常の不一致と同じ。通常の実行は変えない（ベースラインは書かないので、不一致は通常どおり `pixels` か `size`） | 同じ画面を求めない 2 つのステップが 1 つのファイルを共有すると、更新の実行が後の画面でファイルを黙って上書きし、`ok: true` の次の通常の実行が失敗した（手順書は同じ相対パスでの共有を勧めている） |
| I-22 | 全体の期限で打ち切られたシナリオ | シナリオのステップが終わったとき、合格しておらず、全体の期限が尽きていれば（残り 1 ms 未満）、そのシナリオは `error` とし、`failure.error` を `timeout` にする。元のエラーは `failure.error.details.cut_short`（`{code, message, ...}`）に残す。`step` と `action` は元のままにする。すでに `timeout` なら変えない。最上位は `timeout`（終了コード 4）のままで、`failed` のシナリオと `timeout` が混ざることはない | §6.8 は「実行中のシナリオをエラー（`timeout`）とする」と定めている。期限が打ち切った再試行の窓で見つけた不一致は信頼できず、6 が出るべき実際の不一致が 4 として報告されていた |
| I-23 | 予約されたシナリオ名 | シナリオの名前は `report.json` と目印のファイル名 `.scryport-artifacts` にできない（`usage`、Pointer は `/name`。ファイル名から決まる名前も同じ）。どちらもアーティファクトのディレクトリの直下のエントリで、シナリオのディレクトリ `<DIR>/<name>` と衝突する。`.scryport-artifacts` は文字種の規則（先頭は英数字）でもすでに拒否される | `report.json` という名前のシナリオは、ディレクトリを作ってレポートを書けず、すべての結果を失った |
| I-24 | パニック | シナリオの処理（起動からステップまで）のパニックは、そのシナリオだけを `error`（`internal`、`failure` の `step` と `action` はパニックしたステップ）にして、後始末（ログのコピーと、自分が起動したセッションの停止）をしてから、次のシナリオへ進む。ステップの中のコマンドの処理にあるパニックの捕捉（`internal`）は変えない | ステップのコマンド以外（比較、PNG の読み書き、ファイルの複製）でパニックすると、停止の処理を飛ばし、セッションがアイドルタイムアウトまで残った |
| I-25 | `compare --diff` | `--diff` が `EXPECTED` か `ACTUAL` と同じファイルなら、何も書かずに `usage`（`details.reason` は `diff_is_input`）とする。同じファイルの判定は、パスを（存在する部分を）正規化して比べ、さらにハードリンクを（デバイスと i-node で）見る。`--diff` のファイルがまだなければ、親ディレクトリで比べる | 打ち間違いで、コミット済みのベースラインを差分画像で上書きした |
| I-26 | `wait stable --window` のマスクの原点 | `--window` を併せたときのマスクの原点は、撮影する部分（画面で切り詰めたウィンドウ）の左上で、`screenshot --window` が `origin` で報告する位置と同じ。ウィンドウが画面の外にはみ出していなければ、ウィンドウの左上と同じ。ヘルプと手順書をこれに合わせた | 実装（§7.1 の記述と同じ）に対して、手順書とヘルプが「ウィンドウの左上」としていた |
| I-27 | 中断された実行 | `test` はシグナルを扱わない。SIGINT や SIGTERM で終了すると、実行中のセッション（`test-<pid>-<n>`）がアイドルタイムアウト（既定 30 分）まで残りうる。手順書に、`sessions` で探して `stop` する方法を書いた（Phase 4 でシグナルを扱うようにした。[phase4.md](./phase4.md) §7.1） | 中断のたびに止めるには、`signal-hook`（すでに依存にある）でシグナルを受け、実行中のセッションの停止と終了の処理を足す必要がある。範囲が広がるので、今回は文書だけにした。実装で扱うかは今後の課題 |

## 3. スコープ

### 3.1 含むもの

- `compare`: PNG 2 枚の比較（閾値、許容する画素数、マスク、差分画像）
- `wait stable --mask`
- `test`: シナリオの検証と実行、ステップ（`run` と `expect`、`expect_screenshot`、`sleep_ms`）、ベースラインの作成と更新、アーティファクト（実際の画面、期待する画面、差分画像、ログ、`report.json`）
- 終了コード 6 と新しいエラーコード（§7.4）
- 本リポジトリの CI: echo の回帰テストを必須ジョブで、raylib の回帰テストを任意ジョブで実行し、失敗したときにアーティファクトを保存する（§10）
- `agent-guide.md` への追記と `doc/visual-testing.md`

### 3.2 含まないもの

| 項目 | 理由 |
| --- | --- |
| ノードを指定した入力（`click --node`） | シナリオは固定の画面サイズで再生するので、座標を書けば足りる。P2-A9 でも、エージェントは `screen_bounds` から迷わずクリックできた |
| `Input.dispatchEvent` | XTEST の入力で足りる。アプリの中で入力を注入すると、外部からの操作と同じ経路を通らなくなる |
| `Renderer.captureFrame` | 常にアニメーションするアプリの特定のフレームを取り出せても、アニメーション自体がフレーム数で決まらなければ再現しない。変化する領域はマスク（P3-D4）で除き、アニメーションを止める切り替えはアプリに設ける。M0 で静止画面の撮影が再現しなかった場合に限り再検討する |
| `Log.subscribe` | 回帰テストに要るログは `logs` と `expect` で確かめられる |
| 操作の記録（対話的な操作からシナリオを作る機能） | 4 項目の外である。シナリオはエージェントか人が書く |
| シナリオ内の変数、条件分岐、繰り返し、前のステップの結果の参照、エラーを期待するステップ | 形式を小さく保つ |
| シナリオの並列実行 | 順に実行する。並列にしたければ、セッション名とアーティファクトのディレクトリを変えて `test` を複数起動する |
| JUnit XML など他の形式のレポート | JSON の結果と `report.json` で足りる |
| 知覚的な比較、アンチエイリアスの検出、領域を切り出した比較 | P3-D3。画面全体を比べ、マスクで除く |
| 時刻と乱数の制御（faketime など）、フォント環境の固定 | アプリと実行環境（Nix など）の責務とする（§9） |
| MCP、Wayland、他の OS、GPU、録画 | Phase 4 以降 |

## 4. アーキテクチャ

```mermaid
flowchart LR
    Agent[AI Agent / CI] -->|exec| CLI[scryport CLI]
    CLI -->|読み書き| Files[(シナリオ / ベースライン / アーティファクト)]
    CLI -->|JSON / ctl.sock| Sup[supervisor]
    Sup -->|X11| Xvfb
    Sup --- App[Target App]
    App -->|X11 / GLX| Xvfb
```

- `compare` はセッションを使わない。2 つの PNG を読んで比べ、差分画像を書く。
- `test` は CLI のプロセスの中で、シナリオのステップを Phase 1、Phase 2 のコマンドと同じ処理に渡す。各ステップの結果は stdout に出さず、最後に 1 つの JSON にまとめる（Phase 1 §7.1）。
- `expect_screenshot` は、supervisor の `wait_stable`（マスク付き）と `screenshot` を呼び、得た PNG を CLI で比べる。supervisor に比較の機能は加えない。

### 4.1 リポジトリ構成の追加

```
src/visual/image.rs       PNG の読み込み（RGBA8 への変換と画素数の上限）
src/visual/diff.rs        比較、マスク、差分画像
src/cli/compare.rs        compare
src/cli/scenario.rs       シナリオの読み込みと検証（CLI の引数解析を使う）
src/cli/runner.rs         test（シナリオの実行、ベースライン、アーティファクト）
tests/p3_support/         Phase 3 のエラーコードを扱う結合テストの補助
tests/visual/             本リポジトリの回帰テストのシナリオとベースライン
doc/visual-testing.md     シナリオ形式と CI の手順（英語）
```

## 5. 画像比較

### 5.1 入力

- PNG だけを受け付ける。カラータイプとビット深度を問わず RGBA8 に変換してから比べる。グレースケールは R=G=B とし、アルファのない画像は不透明とする。scryport のスクリーンショットは RGBA8 である。
- 画素数は 2^26（RGBA8 で 256 MiB）以下とする。これを超える画像は読まない（§11）。

### 5.2 判定

- 画素ごとに delta = max(|R1−R2|, |G1−G2|, |B1−B2|, |A1−A2|) を求める。
- マスクに含まれる画素は比べない。画像からはみ出したマスクは、画像の内側の部分だけが効く。
- `diff_pixels` は、マスクの外で delta が `threshold` を超える画素の数である。`max_delta` は、マスクの外の delta の最大値である。
- 寸法が同じで、`diff_pixels` が `max_diff_pixels` 以下なら一致とする。
- 既定値は `threshold` が 0、`max_diff_pixels` が 0（完全一致）とする。M0 で、静止画面が同一環境の中でも環境の間でも完全に一致したためである（P3-S1、P3-S2）。

### 5.3 結果

| フィールド | 意味 |
| --- | --- |
| `width`, `height` | 画像の寸法 |
| `diff_pixels` | 異なる画素の数 |
| `max_delta` | delta の最大値（0〜255） |
| `bbox` | 異なる画素を囲む最小の矩形 `{x, y, width, height}`。異なる画素がなければ `null` |
| `threshold`, `max_diff_pixels` | 判定に使った値 |
| `diff` | 書いた差分画像の絶対パス。書かなかった場合は `null` |

### 5.4 差分画像

寸法が同じで、マスクの外に delta が 0 でない画素が 1 つ以上あるときに書く。期待する画像と同じ寸法の RGBA8 の PNG で、各画素を次の色で塗る。

| 画素 | 色 |
| --- | --- |
| delta > `threshold` | 赤 (255, 0, 0) |
| 0 < delta ≤ `threshold`（許容した差） | 黄 (255, 200, 0) |
| マスクの中 | 青 (0, 0, 160) |
| 一致 | 灰色 (g, g, g)。g = 192 + L / 4（L は期待する画像の輝度 (299R + 587G + 114B) / 1000、整数除算） |

## 6. シナリオ

### 6.1 例

```json
{
  "scenario": 1,
  "name": "echo-click",
  "description": "the marker follows a click and a key changes the background",
  "launch": ["--width", "800", "--height", "600", "--", "scryport-echo"],
  "steps": [
    {"expect_screenshot": "echo-click/initial.png"},
    {"run": ["click", "100", "100"]},
    {"expect_screenshot": "echo-click/clicked.png"},
    {"run": ["windows"], "expect": {"/windows/0/width": 640}},
    {"run": ["key", "a"]},
    {"expect_screenshot": "echo-click/key.png", "mask": [{"x": 0, "y": 0, "width": 10, "height": 10}]}
  ]
}
```

### 6.2 最上位のフィールド

| フィールド | 必須 | 意味 |
| --- | --- | --- |
| `scenario` | ○ | 形式の版。`1` だけを受け付ける |
| `name` | | シナリオの名前。セッション名と同じ文字種（`[A-Za-z0-9][A-Za-z0-9_.-]{0,63}`）。省略するとファイル名から拡張子を除いたもの（文字種に合わなければ誤り）。アーティファクトのディレクトリ名に使うので、1 回の `test` の中で重複してはならず、`report.json` にもできない（§2.1 I-23） |
| `description` | | 説明。実行には使わない |
| `launch` | ○ | `launch` の引数列。`--` とアプリのコマンドを含む。`--session`、`--replace`、`--verbose` は書けない |
| `steps` | ○ | ステップの配列。空でもよい |

### 6.3 ステップ

各ステップは、次の表の最初の列のキーをちょうど 1 つ持つオブジェクトである。表にないキーは誤りとする（打ち間違いを黙って無視しないため）。どのステップも、説明用の `note`（文字列）を持てる（検査はするが、実行には使わない）。`run`、`expect_screenshot`、`sleep_ms` のうち 2 つ以上を同じステップに書くことはできない。「併せて書けるキー」の列にないキーは、そのステップでは誤りとする（§2.1 I-5）。

| キー | 併せて書けるキー | 動作 |
| --- | --- | --- |
| `run` | `expect` | CLI の引数列を 1 つのコマンドとして実行する。使えるコマンドは `status`、`logs`、`windows`、`resize`、`screenshot`、`move`、`click`、`drag`、`scroll`、`key`、`type`、`wait`（すべての種類）、`inspect`（すべての種類）である。`--timeout` でそのステップの期限を指定できる。`--session` と `--verbose` は書けない |
| `expect_screenshot` | `mask`、`threshold`、`max_diff_pixels`、`stable_ms`、`timeout_ms` | 画面全体を撮影し、値に書いたパスのベースラインと比べる（§6.5） |
| `sleep_ms` | — | 指定したミリ秒（0〜60000）だけ待つ。Adapter がなく、常にアニメーションするアプリのためにある（agent-guide §7 の 3） |

`expect` は、JSON Pointer（RFC 6901）から期待する値への対応である。コマンドが成功したときに stdout に出すはずの JSON（`ok` を含む）で、各 Pointer が指す値が期待する値と等しければ一致とする。等しさは JSON の値として判定する。オブジェクトのキーの順序は問わず、数値は値で比べる（`1` と `1.0` は等しい）。Pointer が指す値がなければ不一致とする。

`run` のコマンドがエラーを返したら、そのステップはエラーとする（§6.4）。

`expect_screenshot` の値の範囲: `threshold` は 0〜255、`max_diff_pixels` は 0 以上、`stable_ms` と `timeout_ms` は 1 以上。`mask` は矩形の配列で、各矩形の `x` と `y` は 0 以上、`width` と `height` は 1 以上の整数である（ほかのキーは誤り）。`timeout_ms` は `stable_ms` より大きくなければならない（既定値を補って比べる。§2.1 I-5）。

### 6.4 実行

`scryport test` は次の順に処理する。

1. 指定されたすべてのシナリオを読み、検証する。1 つでも誤りがあれば、何も実行せずに `usage` を返す。`details` にはファイルのパスと、誤りの位置を JSON Pointer で入れる。
2. アーティファクトのディレクトリを用意する（§6.7）。
3. シナリオを指定された順に 1 つずつ実行する。
   1. セッションを起動する。セッション名は、`--session` があればそれを、なければ `test-<pid>-<n>`（`n` はシナリオの番号）を使う。`SCRYPORT_SESSION` と `default` は使わない。`launch` の引数列の前に `--env LC_ALL=C.UTF-8 --env TZ=UTC` を置くので、シナリオの `--env` が優先する。
   2. ステップを順に実行する。ステップが不一致かエラーになったら、残りのステップは実行しない。
   3. 合格しなかった場合は、セッションディレクトリのログ（`*.log`）をアーティファクトにコピーする。
   4. セッションを停止する。合否、エラー、期限切れに関わらず停止する。
4. 結果を `report.json` に書き、stdout に出す。

シナリオの結果は次のいずれかである。

| `status` | 意味 |
| --- | --- |
| `passed` | すべてのステップが合格した |
| `failed` | `expect` か `expect_screenshot` が一致しなかった（`expect_mismatch`、`image_mismatch`） |
| `error` | 起動、ステップ、停止のいずれかがエラーを返した（`timeout`、`app_exited`、`app_start_failed` など）。アプリのクラッシュもここに入る |
| `skipped` | 全体の期限が過ぎたので実行しなかった |

### 6.5 `expect_screenshot`

通常の実行:

1. マスクの外が `stable_ms`（既定 300。P3-S4）の間変化しなくなるのを待つ（マスク付きの `wait stable` と同じ処理）。
2. 画面全体を撮影し、ベースラインと比べる（§5。マスク、`threshold`、`max_diff_pixels` はステップの値を使う）。
3. 一致すれば合格とする。一致しなければ 1 に戻る。
4. `timeout_ms`（既定 5000。P3-S4）を過ぎたら、最後の撮影の結果で不一致（`image_mismatch`）とする。一度も安定しなかった場合は `timeout`（エラー）とし、変化し続ける領域をマスクで除くようヒントで促す。

- ベースラインのファイルがなければ、1 回目の撮影の後で不一致とする（`image_mismatch`、`details.reason` は `baseline_missing`）。ヒントで `--update-baselines` を促す。
- 不一致のときは、実際の画面、ベースラインの写し、差分画像をアーティファクトに残す（§6.7）。

`--update-baselines` を付けた実行:

- 1 の後に撮影する。ベースラインがないか、比べて一致しない場合だけ、その撮影をベースラインとして書く（ディレクトリがなければ作る）。書いたパスは結果の `updated` に入る。一致したベースラインは書き換えない。同じ実行の中で、先のステップが書いたか確かめたベースラインを後のステップが使うときは、書かずに先の画像と比べ、違えば `image_mismatch`（`baseline_conflict`）とする（§2.1 I-21）。
- 安定しなかった場合は `timeout`（エラー）とする。

### 6.6 パスの解決

| パス | 相対パスの基準 |
| --- | --- |
| `launch` のアプリのコマンド | `launch` と同じ。`--cwd` があればそれ、なければ `test` を実行したディレクトリ。`/` を含まない名前は `PATH` から探す |
| `expect_screenshot` のベースライン | `--baselines DIR` があればそれ、なければシナリオファイルのあるディレクトリ |
| `run` の `screenshot --output`、`inspect ... --output` | そのシナリオのアーティファクトのディレクトリ（`<DIR>/<name>/`） |

### 6.7 アーティファクト

- `--artifacts DIR`（既定は `test` を実行したディレクトリの `scryport-artifacts`）に書く。ディレクトリがなければ作り、目印のファイル `.scryport-artifacts` を置く。
- 実行の始めに、目印のあるディレクトリは中身（目印を除く）を消してから使う。空のディレクトリには目印を置いて使う。目印がなく空でないディレクトリは使わず、何も消さずに `usage` を返す（利用者のファイルを消さないため）。
- ベースラインがアーティファクトのディレクトリの中になる指定（`--baselines`、またはシナリオのベースラインの位置）と、目印のあるアーティファクトのディレクトリの中にシナリオのファイルがある指定も、何も消さずに `usage`（`details.path`）で拒否する（§2.1 I-7）。
- 構成（`i` はステップの添字、`stem` はベースラインのファイル名から拡張子を除いたもの）:

```
<DIR>/report.json                     結果（stdout の結果と同じ内容）
<DIR>/<name>/                         シナリオごとのディレクトリ
<DIR>/<name>/<i>-<stem>.actual.png    一致しなかった撮影
<DIR>/<name>/<i>-<stem>.expected.png  ベースラインの写し
<DIR>/<name>/<i>-<stem>.diff.png      差分画像（寸法が同じとき）
<DIR>/<name>/*.log                    合格しなかったときのセッションのログ
```

### 6.8 期限

- `test` の `--timeout`（既定 600000）は全体の期限である。各ステップの期限は、そのステップの期限（`run` はそのコマンドの既定値か `--timeout`、`expect_screenshot` は `timeout_ms`）と、全体の残り時間の短い方とする。
- 全体の期限が過ぎたら、実行中のシナリオをエラー（`timeout`）とし、残りのシナリオを `skipped` にして、`timeout` を返す。合格せずに期限が尽きたシナリオは、不一致を見つけていても `error`（`timeout`）とする（§2.1 I-22）。
- セッションの停止は期限の後でも行う。このため `test` は、停止にかかる時間（最大 5 秒）だけ `--timeout` を超えることがある。

## 7. CLI 仕様

Phase 1 §7 の共通規約に従う。

### 7.1 追加するコマンドとフラグ

| コマンド | 機能 |
| --- | --- |
| `compare <EXPECTED> <ACTUAL> [--threshold N] [--max-diff-pixels N] [--mask X,Y,W,H]... [--diff PATH]` | 2 つの PNG を比べる。セッションを使わない |
| `test <SCENARIO>... [--baselines DIR] [--artifacts DIR] [--update-baselines]` | シナリオを実行する。`SCENARIO` にディレクトリを渡すと、直下の `*.json` を名前順に実行する |
| `wait stable [--quiet-ms N] [--window ID] [--mask X,Y,W,H]...` | マスクの外だけで画面の変化を判定する。`--window` と併せた場合、マスクの座標はそのウィンドウの切り出しの左上（`screenshot --window` が `origin` で報告する位置）を原点とする（§2.1 I-26） |

- `compare` の `EXPECTED` は基準の画像（ベースライン、または操作の前のスクリーンショット）、`ACTUAL` は比べる画像である。
- `compare` で、ファイルがない、PNG として読めない、画素数の上限を超える場合は `usage` とする（`details.path`、`details.reason`）。`--diff` の親ディレクトリがない場合も `usage` とする。
- `--threshold` は 0〜255、`--max-diff-pixels` は 0 以上。`--mask` の `X` と `Y` は 0 以上、`W` と `H` は 1 以上。
- `--diff` は、差分画像を書く条件（§5.4）を満たしたときだけ書く。書かなかった場合、そのパスにある既存のファイルには触れない。`--diff` が `EXPECTED` か `ACTUAL` と同じファイルなら、何も書かずに `usage` とする（§2.1 I-25）。
- `compare` と `test` は、セッション名を `SCRYPORT_SESSION` や `default` から決めない。`compare` はセッションを使わず、`test` は §6.4 の名前を使う。
- `test` で、シナリオのファイルがない場合、ディレクトリに `*.json` がない場合は `usage` とする。

### 7.2 `compare` の出力

一致:

```json
{"ok":true,"expected":"/work/base.png","actual":"/work/now.png","width":800,"height":600,"diff_pixels":0,"max_delta":0,"bbox":null,"threshold":0,"max_diff_pixels":0,"diff":null}
```

不一致:

```json
{"ok":false,"error":{"code":"image_mismatch","message":"81 pixels differ (at most 0 allowed)","hint":"see where in the diff image: /work/diff.png","details":{"reason":"pixels","expected":"/work/base.png","actual":"/work/now.png","width":800,"height":600,"diff_pixels":81,"max_delta":225,"bbox":{"x":96,"y":96,"width":9,"height":9},"threshold":0,"max_diff_pixels":0,"diff":"/work/diff.png"}}}
```

寸法が違う場合は、`details.reason` を `size` とし、`expected_size` と `actual_size`（`{width, height}`）を入れる。差分画像は書かない。

### 7.3 `test` の出力

すべて合格した場合:

```json
{"ok":true,"passed":1,"failed":0,"errors":0,"skipped":0,"updated":0,"elapsed_ms":4210,"artifacts":"/work/scryport-artifacts","report":"/work/scryport-artifacts/report.json","scenarios":[{"name":"echo-click","file":"/work/tests/visual/echo-click.json","status":"passed","steps":6,"elapsed_ms":4105,"updated":[],"artifacts":"/work/scryport-artifacts/echo-click","failure":null}]}
```

合格しなかったシナリオがある場合は、同じ内容を `error.details` に入れる。

```json
{"ok":false,"error":{"code":"test_failed","message":"1 of 1 scenarios failed","hint":"details are in /work/scryport-artifacts/report.json and in the directories under /work/scryport-artifacts","details":{"passed":0,"failed":1,"errors":0,"skipped":0,"updated":0,"elapsed_ms":9120,"artifacts":"/work/scryport-artifacts","report":"/work/scryport-artifacts/report.json","scenarios":[{"name":"echo-click","file":"/work/tests/visual/echo-click.json","status":"failed","steps":3,"elapsed_ms":9010,"updated":[],"artifacts":"/work/scryport-artifacts/echo-click","failure":{"step":2,"action":"expect_screenshot","error":{"code":"image_mismatch","message":"81 pixels differ (at most 0 allowed)","details":{"reason":"pixels","baseline":"/work/tests/visual/echo-click/clicked.png","actual":"/work/scryport-artifacts/echo-click/2-clicked.actual.png","expected":"/work/scryport-artifacts/echo-click/2-clicked.expected.png","diff":"/work/scryport-artifacts/echo-click/2-clicked.diff.png","width":800,"height":600,"diff_pixels":81,"max_delta":225,"bbox":{"x":96,"y":96,"width":9,"height":9},"threshold":0,"max_diff_pixels":0}}}}]}}}
```

- `steps` は実行したステップの数である。`updated` は、最上位では書いたベースラインの数、シナリオごとでは書いたベースラインの絶対パスの配列である。
- `failure.step` は `steps` の添字（0 始まり）である。起動と停止の失敗では `null` とし、`action` を `launch` か `stop` にする。`action` はステップでは `run`、`expect_screenshot`、`sleep_ms` のいずれかである。
- `expect` の不一致は `expect_mismatch` とし、`details.mismatches` に `{pointer, expected, actual}` の配列を入れる。値がない場合は `actual` を `null`、`missing` を `true` にする。

### 7.4 終了コードとエラーコード

Phase 1 §7.2 の表に 6 を加える。既存のエラーコードの終了コードは変えず、既存のコマンドが 6 を返すことはない。

| コード | 意味 | 対応する `error.code` |
| --- | --- | --- |
| 0 | 成功 | — |
| 1 | 実行時エラー | Phase 1、Phase 2 のもの、`test_error` |
| 2 | 使い方の誤り | Phase 1、Phase 2 のもの |
| 3 | セッション状態の不整合 | Phase 1、Phase 2 のもの |
| 4 | タイムアウト | `timeout` |
| 5 | アプリが動いていない | `app_exited`、`app_not_running` |
| 6 | 検証の不一致 | `image_mismatch`、`expect_mismatch`、`test_failed` |

追加するエラーコード:

| `error.code` | 終了コード | 意味 |
| --- | --- | --- |
| `image_mismatch` | 6 | 画像が一致しない。`compare` が返す。シナリオでは `expect_screenshot` の不一致の理由として `failure.error` に現れる |
| `expect_mismatch` | 6 | `expect` が一致しない。シナリオの `failure.error` にだけ現れる |
| `test_failed` | 6 | 1 つ以上のシナリオが `failed` で、`error` のシナリオはない |
| `test_error` | 1 | 1 つ以上のシナリオが `error` になった |

終了コードを増やす理由:

- CI とエージェントにとって、「アプリの出力が期待と違う」と「検証を実行できなかった」は、次にとる行動が違う。前者ではアプリを直すか、意図した変更ならベースラインを更新する。後者では環境、ツール、アプリの異常を調べ、再実行するかを決める。CI のスクリプトは終了コードで分岐することが多い。
- 既存の 1〜5 は、コマンドが目的を果たせなかった理由の分類であり、検証の不一致はそのどれにも当たらない。実行時エラーの 1 に入れると、`compare` で画像が違うことと PNG を読めないことを、終了コードで区別できない。
- `diff`、`cmp`、`git diff --exit-code` が、差異と障害を別の終了コードで返すのと同じ考え方である。
- 互換性: 既存のエラーコードの終了コードは変わらず、既存のコマンドは 6 を返さない。細かい分岐を `error.code` で行うという規約（Phase 1 §7.2）もそのままである。

`test` の判定は次の順に行う: シナリオの誤り（`usage`）→ 全体の期限切れ（`timeout`）→ `error` のシナリオがある（`test_error`）→ `failed` のシナリオがある（`test_failed`）→ 成功。（Phase 4 で中断 `interrupted` を加えた。[phase4.md](./phase4.md) §7.1）

## 8. supervisor の変更

- `wait_stable` に省略できる引数 `masks`（矩形の配列）を加える。画面のハッシュを、マスクの外の画素だけから計算する。省略した場合は従来と同じハッシュになる。
- ほかに変更はない。

## 9. 再現性

- 画面の寸法、色深度、DPI、キーボード配列は `launch` で固定される（Phase 1 §6.1）。シナリオでは `--width` と `--height` を明示することを勧める。
- `test` はロケールとタイムゾーンを固定する（P3-D10）。Phase 1 §15 で Phase 3 に送った「ロケールの固定」は、これで扱う。対話的に使う `launch` は従来どおり親の値を引き継ぐ。
- 時刻、乱数、アニメーションは scryport からは制御しない。アプリに決定的に動く切り替え（乱数のシード、アニメーションの停止など）を設け、シナリオの `launch` で指定する。変化し続ける領域はマスクで除く。
- フォントや描画ライブラリは実行環境で決まる。ベースラインは、作った環境と同じ環境（同じ Nix flake、同じコンテナイメージ）で比べる。環境ごとにベースラインを分ける場合は `--baselines` で切り替える。
- M0 では、x86_64 の 6 つの環境（ローカルの Nix とコンテナ、GitHub Actions のランナー 3 台と、その上のコンテナ。CPU は AVX-512 の有無を含む 3 機種）で、echo と raylib の静止画面が画素単位で一致した（P3-S2）。ただし llvmpipe の描画は CPU の機能の水準に依存しうる（`GALLIUM_OVERRIDE_CPU_CAPS=sse4.1` で画像が変わる）。AVX2 を持たない CPU などで一致しない場合は、シナリオの `launch` に `--env GALLIUM_OVERRIDE_CPU_CAPS=sse4.1` を書くと、測った全環境で同じ画像になる（P3-S5）。
- 本リポジトリのベースラインは x86_64 で作り、x86_64 の CI でだけ確かめる。aarch64 では確かめない。

## 10. 検証用アプリと本リポジトリの CI

### 10.1 検証用アプリ

`fixtures/echo` と `fixtures/raylib-odin` は変更せずに使う。テストは次の振る舞いを前提にする。

- echo: 背景は既定で 0x1E1E1E。最後にクリックした位置を中心に 9×9 の黄色のマーカーを描き、キー入力のたびに背景色を切り替える。`--animate` はウィンドウ全体の背景を 50 ms ごとに 2 色で切り替え、`--delay-ms` はウィンドウの表示を遅らせ、`--print-env` は環境変数を 1 行の JSON で stdout に出す。描画は X11 のコア描画だけで、フォントを使わない。
- raylib: ラベル付きの立方体 5 つを描き、クリックした立方体を選択して色を変える。Adapter で状態（`/selected`）とノードの位置を公開する。`--animate` はカメラをフレームごとに一定量だけ回す（回転量は時刻ではなくフレーム数で決まる）。文字は raylib に組み込まれたフォントで描き、システムのフォントを使わない。描画は Mesa のソフトウェアレンダラ（llvmpipe）による。

### 10.2 CI

- `tests/visual/` に echo のシナリオとベースラインを置き、`tests/visual_regression.rs` が `scryport test` で実行する。これは必須ジョブ（`test` と `container`）で動く。echo は X11 のコア描画だけを使い、M0 で全環境で一致した（P3-S2）。ベースラインはコミットし、完全一致で比べる。
- raylib のシナリオは任意ジョブ（`raylib-odin`）で実行する。M0 で全環境で一致したので（P3-S2）、ベースラインをコミットし、完全一致で比べる。Mesa の環境変数は設定しない。
- テストは、環境変数 `SCRYPORT_TEST_ARTIFACTS` があれば、その下にアーティファクトを書く。CI はこれをワークスペースの下に設定し、ジョブが失敗したときにアップロードする。
- 結合テストは Phase 2 と同じく、Phase 3 のエラーコードを `tests/p3_support` で扱う。Phase 1、Phase 2 のテストファイルは変えない。

## 11. セキュリティ

- シナリオはアプリを起動する。スクリプトと同じく、信頼できるシナリオだけを実行する。
- スクリーンショット、ベースライン、アーティファクト、コピーしたログには、画面とアプリの出力がそのまま含まれる。ベースラインをコミットする前に、機密情報が写っていないことを確かめる（手順書に明記する）。
- PNG の読み込みには画素数の上限（§5.1）を設け、巨大な画像でメモリを使い尽くさないようにする。
- `test` が消すのは、目印のあるアーティファクトのディレクトリの中身だけである（§6.7）。書くのは、アーティファクトのディレクトリと、`--update-baselines` を付けたときのベースラインだけである。ベースラインの場所と実行するシナリオのファイルがアーティファクトのディレクトリの中にある場合は、消す前に拒否する（§6.7、§2.1 I-7）。

## 12. 受け入れ基準

| # | 基準 | 確認方法 |
| --- | --- | --- |
| P3-A1 | `compare` が、同じ画像を一致、違う画像を不一致と判定し、`diff_pixels`、`max_delta`、`bbox`、差分画像が §5 のとおりになる。`threshold`、`max_diff_pixels`、マスク、寸法の違い、読めないファイルを §7 のとおりに扱う。echo のクリックの前後のスクリーンショットでは、`bbox` がマーカーの矩形と一致する | 単体テスト、結合テスト |
| P3-A2 | 不一致は終了コード 6（`image_mismatch`、`test_failed`）、実行できなかったシナリオは 1（`test_error`）、全体の期限切れは 4、シナリオの誤りは 2 で返る。既存のエラーコードの終了コードは変わらず、Phase 1、Phase 2 のテストは変更なしで通る | 結合テスト |
| P3-A3 | `wait stable --mask` は、echo の `--animate` で変化し続けるウィンドウをマスクすれば成功し、マスクしなければ従来どおり `timeout` になる。`expect_screenshot` も同じく、マスクすれば合格し、しなければ `timeout`（エラー）になる | 結合テスト |
| P3-A4 | シナリオのステップが順に実行され、`expect` の一致と不一致が §6.3 のとおりに判定される。合格、不一致、エラー、期限切れのいずれでも、`test` の後にセッション、プロセス、ソケットが残らず、既存のセッションには触れない。目印のない空でないディレクトリをアーティファクトに指定すると、何も消さずに `usage` を返す | 結合テスト |
| P3-A5 | 同じ環境では、`--update-baselines` で作ったベースラインに対して、同じシナリオが続けて 3 回合格する。別の名前のセッションで並列に実行しても（別のディスプレイ番号）合格する | 結合テスト（echo） |
| P3-A6 | 操作を変えたシナリオは `failed`（`image_mismatch`）になり、アーティファクトに実際の画面、ベースラインの写し、差分画像が残る。差分の `bbox` は変わった領域を囲む。`--update-baselines` の後は合格する。ベースラインがなければ `failed` になり、ベースラインは作られない | 結合テスト（echo） |
| P3-A7 | コミットした echo のベースラインに対するシナリオが、CI の必須ジョブ（`test` と `container`）で合格する | CI |
| P3-A8 | raylib の静止したシーン（立方体を選択する前と後）のシナリオが、任意ジョブで合格する。コミットしたベースラインと完全一致で比べる（§10） | 任意の Nix ジョブ |
| P3-A9 | 利用手順書だけを読んだエージェントが、raylib の fixture で、立方体を選択した後の画面の回帰テストをシナリオとして書き、ベースラインを作り、再生して合格させる。さらに、選択する立方体を変えたシナリオで `test` が失敗することを確かめ、差分の位置を報告できる。操作回数とトークン消費量を記録する | 実際のエージェントで試行 |

P3-A7、P3-A8 の結果（2026-12-10）:

- P3-A7: echo のシナリオが、GitHub Actions（PR #7 の実行 48486711652、全ジョブ成功）の必須ジョブ `test` と `container` で合格した。
- P3-A8: raylib のシナリオが、同じ実行の任意ジョブ `raylib-odin` で合格した。ログに raylib_visual の 1 passed が出ていた。

P3-A9 の試行結果（2026-12-10）:

条件:

- 新しいエージェントを 1 体（Claude Sonnet を指定。エージェントからの確認は取っていない）起動した。渡したのは、ca8d308 の時点の `doc/agent-guide.md` と `doc/visual-testing.md` の写し、開発シェルの環境を引き継ぐ `scryport` のラッパー、Adapter 入りで静止した（`--animate` なし）raylib の fixture（PATH 上の `scryport-raylib-odin`）、空の作業ディレクトリである。リポジトリの他のファイルとソースコードは読ませなかった。
- スクリーンショットや PNG を画像として見ることを禁じ、scryport の JSON だけで作業させた。
- 作業は 2 つ。(1) raylib のアプリを起動し、ラベル `beta` の立方体をクリックし、選択後の画面をベースラインと比べるシナリオを書く。ベースラインを作り、再生して合格させる。(2) 同じベースラインに対して `epsilon` を選択する 2 つ目のシナリオを作り、`test` が失敗することを確かめ、差分の位置を報告する。

| 項目 | 結果 |
| --- | --- |
| 成否 | 作業 1、2 とも成功 |
| 確認の根拠 | 作業 1: `--update-baselines` の実行は `ok:true`、`passed:1`、`updated:1`、再生は `ok:true`、`passed:1`、`updated:0`。`inspect state --pointer /selected` の `expect`（`/state` が `"cube-1"`）が両方で合格した。作業 2: 終了コード 6、`error.code` は `test_failed`、4 番目のステップ `expect_screenshot` が `image_mismatch`。`diff_pixels` 28966、`max_delta` 191、`bbox` は x 112、y 270、幅 578、高さ 198。エージェントは、これが `epsilon` の `screen_bounds`（112,270、137x137）と `beta` の `screen_bounds`（536,303、154x166）の和集合であり、2 つの立方体の選択表示だけが違うと判断した |
| scryport コマンド数 | 13（うち 1 回は、相対パスのシナリオが想定外のカレントディレクトリで解決されたことによる `usage` エラー） |
| ツール呼び出し | ハーネスの数で 19、エージェント自身の数で 18（Read 2、Write 2、Bash 14）。Bash のうち 6 回は、サンドボックスが `cd` などのシェルの形を禁じたために拒否された（scryport とは無関係） |
| 画像の閲覧 | 0 |
| トークン | 73,250（ハーネスの使用量報告） |
| 所要時間 | 87 秒 |

手順:

- `beta` の探索として、`launch --width 800 --height 600`、`wait adapter`、`inspect tree --label beta`、`stop` を実行した。`epsilon` についても同じ 4 つを実行した。
- `test --help` を読んだ。
- `test` を相対パスで実行して `usage` になった後、絶対パスで `--update-baselines` を付けて実行し、ベースラインを作った。続けて同じシナリオを再生して合格させた。
- `epsilon` のシナリオを `--baselines` を付けて実行し、終了コード 6 を得た。
- 最終的な `beta` のシナリオは、`wait adapter`、`beta` の `screen_bounds` の中心（613,386）への `click`、`wait frames`、`inspect state --pointer /selected` の `expect`、`expect_screenshot` の順である。

所見:

- P3-A9 は満たした。手順書だけを読んだエージェントが、画像を見ずに、シナリオを書き、ベースラインを作り、再生して合格させ、立方体を変えたシナリオの失敗と差分の位置を報告できた。
- 選択の確認は、`inspect state` の `expect` が担った。ベースラインの画像は見ていないため、ベースラインが選択後の画面であることの確かさも、この `expect` による。
- 試行は 1 回だけで、使ったモデルは確認できていない。Adapter なしの場合や、動くシーンは試していない。トークンのうち手順書を読む分の内訳は計測していない。
- エージェントが挙げた手順書の問題と、この試行の後に行った対応は次のとおり。
  1. Adapter のあるアプリの例がなく、座標を探す探索のセッションをキューブごとに行った。`visual-testing.md` に §3.4 を加えた。探索のセッション（`launch`、`wait adapter`、`inspect tree`、`stop`）、`--label` なしで全ノードが 1 回で得られること、`screen_bounds` の中心を整数除算で求めること、固定の `--width`、`--height` の静止したシーンでは座標が変わらないこと、`wait adapter` から `expect_screenshot` までのシナリオを示す。値は `tests/visual/raylib-select.json` と実行で確認した（`gamma` は 545,287）。`agent-guide.md` §3.2 からそこへ案内した。
  2. `test` は Adapter を待たないため、`inspect` の前に `wait adapter` のステップが要ることが書かれていなかった。`visual-testing.md` §3.2 に追記した。`test` は `launch` を呼ぶだけで待たないことを、`src/cli/runner.rs` の `launch` で確かめた。
  3. 同じディレクトリのシナリオは同じ相対パスでベースラインを共有できること（`--baselines` が要るのは別のディレクトリのとき）を、`visual-testing.md` §3.3 に追記した。
  4. 失敗する `expect_screenshot` は `timeout_ms`（既定 5000）をすべて使う。失敗を期待するシナリオでは小さくする案内を §3.3 に加えた。
  5. ベースラインを画像で見ずに確かめる方法として、各 `expect_screenshot` に `inspect state` などの `expect` を組み合わせることを、`visual-testing.md` §5 の手順 3 に加えた。
  6. サンドボックスのシェルが `cd` などを禁じた問題は、scryport ではなく試行の環境の制約である。対応しない。
  7. シナリオのパスと既定の `--artifacts` がカレントディレクトリからの相対であることを、`agent-guide.md` の `test` に 1 文で加えた。

## 13. 実装順序

### M0 — 事前検証

| # | 検証内容 | 影響する決定 |
| --- | --- | --- |
| P3-S1 | 同一環境での再現性: echo（静止、クリックの後、キー入力の後）と raylib（静止、立方体の選択の後）で、1 つのセッションの中で繰り返した撮影、別のセッションでの撮影、別のディスプレイ番号（並列のセッション）での撮影が、画素単位で一致するか。ポインタの位置が撮影に写り込まないか | `threshold` と `max_diff_pixels` の既定値、P3-A5 |
| P3-S2 | 環境間の再現性: P3-S1 の画面が、ローカルの Nix、ローカルのコンテナ（`ci/container-test.sh` と同じ構成）、GitHub Actions のランナー（Nix）、ランナーの上のコンテナで一致するか。ランナーでは 3 回以上実行し、CPU の機種を記録する。一致しない場合は、異なる画素の数、delta の最大値、範囲を測る | ベースラインをコミットできるか（P3-D9、§10、P3-A7、P3-A8）、GL アプリに勧める許容値 |
| P3-S3 | アニメーションする画面: echo の `--animate` と raylib の `--animate` で、連続した撮影がどれだけ違うか。echo のウィンドウの外（ルートウィンドウ）は変化しないか | P3-D8、P3-A3 の試験方法 |
| P3-S4 | 所要時間: 800×600 と 1280×800 の画面で、`screenshot`（取得と PNG の書き出し）、PNG の読み込み、比較にかかる時間 | `stable_ms` と `timeout_ms` の既定値 |
| P3-S5 | Mesa の設定: raylib の撮影が `LP_NUM_THREADS=1`、`LP_NATIVE_VECTOR_WIDTH=128`、`GALLIUM_OVERRIDE_CPU_CAPS=sse4.1` で変わるか。P3-S2 で環境間に差がある場合に、これらの設定で一致するようになるか | P3-D10 の Mesa の既定値 |

撮影は PNG のバイト列ではなく、RGBA8 に変換した画素で比べる。測定用のコードと生データはリポジトリに含めない。

M0 の結果による決め方:

| 結果 | 決定 |
| --- | --- |
| P3-S1 で、各環境の静止画面の撮影がすべて一致する | 既定値を完全一致（`threshold` 0、`max_diff_pixels` 0）とする |
| P3-S1 で一致しない | 原因を特定するまで M1 に進まず、方式（P3-D3、P3-D8）を見直す |
| P3-S1 で、ポインタが撮影に写り込む | `expect_screenshot` の撮影の前に、ポインタを画面の右下の隅に移す |
| P3-S1 で、raylib の静止画面に `wait stable` が成立しない | 連続した撮影で違う範囲を調べる。範囲が局所的なら、raylib のシナリオでその範囲をマスクする（安定の判定にも同じマスクが効く）。画面全体に及ぶなら、安定の判定に許容値を使えるよう P3-D8 を見直す（M1 に進む前に計画を見直す） |
| P3-S2 で、echo が全環境で一致する | echo のベースラインをコミットし、必須ジョブで完全一致で比べる（P3-A7） |
| P3-S2 で、echo が環境間で一致しない | 必須ジョブでは、同じジョブの中でベースラインを作って比べる。コミットしたベースラインとは比べない |
| P3-S2 で、raylib がローカルの Nix と全ランナーで一致する | raylib のベースラインもコミットし、任意ジョブで完全一致で比べる |
| raylib が一致せず、P3-S5 のいずれかの設定で一致する | その設定を `test` の既定の環境変数に加え（P3-D10）、ベースラインをコミットする |
| raylib が一致せず、差が小さい（異なる画素が画面の 1% 未満） | ベースラインをコミットし、raylib のシナリオに、観測した差を上回る `threshold` と `max_diff_pixels` を書く。既定値は変えない |
| raylib の差が大きい | 任意ジョブの中でベースラインを作って比べる（同じ環境での再現性だけを確かめる） |
| P3-S3 で、echo のウィンドウの外が変化しない | P3-A3 を、echo の `--animate` のウィンドウをマスクする方法で確かめる |
| P3-S4 で、安定の確認から比較までの 1 回が 1280×800 で 1000 ms 以下 | `stable_ms` 300、`timeout_ms` 5000 のままとする |
| 1000 ms を超える | `timeout_ms` を 1 回の時間の 5 倍（1000 ms 単位に切り上げ）にする |

M0 の結果（すべて完了。測定用のコードと生データはリポジトリに含めていない）:

測定した環境は x86_64 の 6 つである。ローカルの Nix とコンテナ（AMD Ryzen 7 7735HS、AVX2）、GitHub Actions のランナー 3 台（AMD EPYC 7763: AVX2、EPYC 9V45 と EPYC 9V74: AVX-512）、EPYC 7763 のランナーの上のコンテナ（`ci/container-test.sh` と同じ構成）である。どれも同じ flake の Xvfb（xorg-server 21.1.25）と Mesa 26.3.1 を使った。撮影は、RGBA8 に変換した画素のハッシュで比べた。

| # | 結果 | 決まったこと |
| --- | --- | --- |
| P3-S1 | 各環境で、静止画面の 7 つの構成（echo の静止、クリックの後、キー入力の後、ポインタを 4 か所に動かした場合、1280×800 の画面、raylib の静止、立方体の選択の後）が、1 つのセッションの中の 10 回の撮影、続けて起動した 3 つのセッションの間で、すべて同じ画素になった。echo と raylib の静止画面は、並列に起動した 2 つのセッション（別のディスプレイ番号）でも同じ画素になった。ポインタは撮影に写らない（4 か所に動かしても echo の静止画面と同じ画素）。raylib の静止画面でも `wait stable` は常に成立した（300 ms の静止に 15〜70 ms ほどを加えた時間） | 既定値を完全一致（`threshold` 0、`max_diff_pixels` 0）とする。撮影の前にポインタを動かさない |
| P3-S2 | P3-S1 のすべての静止画面が、6 つの環境のすべてで同じ画素になった。AVX-512 を持つ CPU と持たない CPU の間でも、raylib の画面は一致した。ディスプレイ番号は環境ごとに違った（ローカルは :2 と :3、ランナーは :0 と :1）が、画素には影響しなかった | echo と raylib のベースラインをコミットし、完全一致で比べる。echo は必須ジョブ（P3-A7）、raylib は任意ジョブ（P3-A8）で比べる |
| P3-S3 | echo の `--animate`: ウィンドウの中は 2 つの画像を交互にとり、ウィンドウの外は全環境で変化しなかった。raylib の `--animate`: 連続した撮影の間で 3.2 万〜5.8 万画素が異なり（delta の最大値 245）、異なる範囲は (0, 148) から幅 800、高さ 452 に及ぶ。マスクして残せる静止した領域はほとんどない | P3-A3 は、echo の `--animate` のウィンドウをマスクする方法で確かめる。常にアニメーションする画面は、マスクか、アプリ側でアニメーションを止める切り替えで扱う（P3-D8 のまま） |
| P3-S4 | `screenshot` 1 回の中央値は、800×600 で 75〜136 ms（最大 153 ms）、1280×800 で 157〜277 ms（最大 293 ms）。raylib は描画の負荷があるため、800×600 でも 189〜396 ms（単発の最大 826 ms）。1280×800 の PNG の読み込みは 20〜36 ms、比較は 57〜112 ms（デバッグビルドで測定）。安定の確認（300 ms）から比較までの 1 回は、1280×800 で最も遅い環境でも約 780 ms | `stable_ms` 300、`timeout_ms` 5000 のままとする |
| P3-S5 | `LP_NUM_THREADS=1` と `LP_NATIVE_VECTOR_WIDTH=128` は画像を変えなかった。`GALLIUM_OVERRIDE_CPU_CAPS=sse4.1` は画像を変えた（6 つの環境で同じ画像だが、設定しない場合とは違う）。llvmpipe の描画は CPU の機能の水準に依存しうるが、測った CPU では設定なしで一致した | `test` は Mesa の環境変数を設定しない（P3-D10）。AVX2 を持たない CPU などで画像が一致しない場合の対処として、シナリオの `launch` に `--env GALLIUM_OVERRIDE_CPU_CAPS=sse4.1` を書く方法を手順書で紹介する |

### M1 — 画像比較

- `src/visual`（読み込み、比較、マスク、差分画像）、`compare`、`wait stable --mask`
- 終了コード 6 と `image_mismatch`、`tests/p3_support`
- テスト: P3-A1、P3-A3（`wait stable`）

### M2 — シナリオの実行

- シナリオの読み込みと検証、`test`、`run` と `expect`、`sleep_ms`、セッションの起動と停止、期限、アーティファクトのディレクトリ、`report.json`、ログのコピー
- `expect_mismatch`、`test_failed`、`test_error`
- テスト: P3-A2、P3-A4

### M3 — 画面の確認とベースライン

- `expect_screenshot`、`--baselines`、`--update-baselines`、不一致のときのアーティファクト
- テスト: P3-A3（`expect_screenshot`）、P3-A5、P3-A6

### M4 — CI 連携

- `tests/visual/` の echo のシナリオとベースライン、`tests/visual_regression.rs`
- raylib のシナリオとベースライン
- CI でのアーティファクトのアップロード
- テスト: P3-A7、P3-A8

### M5 — 仕上げ

- `agent-guide.md` への追記、`doc/visual-testing.md`
- P3-A9 の試行
- 本書の暫定値と決定事項の更新（暫定値、実装中に確定した事項、P3-A7〜A9 の結果は反映済み）

## 14. 未決事項

| 項目 | 決める時期 |
| --- | --- |
| 既定の許容値（`threshold`、`max_diff_pixels`）、`stable_ms` と `timeout_ms` の既定値、`test` が設定する Mesa の環境変数 | 決定済み（`threshold` 0、`max_diff_pixels` 0、`stable_ms` 300、`timeout_ms` 5000、Mesa の環境変数は設定しない。§13 の M0 の結果） |
| raylib のベースラインをコミットするか | 決定済み（コミットし、任意ジョブで完全一致で比べる。§13 の M0 の結果） |
| P3-A7、P3-A8（CI での合格）、P3-A9（利用手順書の試行）の結果 | 決定済み（2026-12-10 に §12 へ記録した） |
| 操作の記録（対話的な操作からシナリオを作る機能） | Phase 4 以降。P3-A9 の試行で、シナリオを書く負担を見て検討する |
| ノードを指定した入力（`click --node`）、`Renderer.captureFrame` | Phase 4 以降。P3-A9 の試行と、常にアニメーションするアプリでの使われ方を見て再検討する |
| システムのフォントで文字を描くアプリでの、環境間の再現性 | fixture がシステムのフォントを使わないため、Phase 3 では測らない。必要になれば fixture を加えて測る |
| aarch64 でのベースライン | CI に aarch64 のジョブがないため扱わない |
