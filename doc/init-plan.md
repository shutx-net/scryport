# scryport — 初期構想

> Status: Draft / Exploratory
> 
> 本書は構想の記録であり、今後の調査および設計議論の起点とする。Phase 1 で確定した仕様と技術選定は [phase1.md](./phase1.md) に、Phase 2 の Debug Protocol の仕様は [phase2.md](./phase2.md) に、Phase 3 の Visual Testing の仕様は [phase3.md](./phase3.md) に定める。Phase 4 の MCP サーバーと C ABI の Debug Adapter の仕様は [phase4.md](./phase4.md) に定める。Phase 5 のノードを指定した入力と Debug Protocol の拡張の仕様は [phase5.md](./phase5.md) に定める。Wayland と他の OS は未定である。

## 1. 背景

Web アプリケーション開発では、Chromium、Playwright、Chrome DevTools Protocol (CDP) などを利用することで、AI コーディングエージェントがアプリケーションを起動し、画面を操作し、描画結果や内部状態を検査できる。

一方、Odin、C/C++、Rust、Zig、Go などで開発されるネイティブデスクトップアプリケーションでは、同様の開発体験を提供する仕組みが OS、ウィンドウシステム、UI フレームワーク、描画バックエンドごとに分散している。特に raylib、SDL、OpenGL、Vulkan などを用いた独自描画アプリケーションには、Web の DOM に相当する共通の検査インターフェースが存在しない。

本プロジェクトでは、これらのアプリケーションを AI コーディングエージェントが自律的に操作・検査できる、汎用的な開発ツールを構想する。

## 2. ビジョン

**Playwright や Chrome DevTools が Web アプリケーション開発に提供する体験を、ネイティブデスクトップアプリケーション開発にも持ち込む。**

単なる GUI 自動操作ツールではなく、外部からの操作・視覚的検査と、アプリケーション自身が公開する構造的な検査機能を組み合わせる。AI エージェントがソースコードの変更から動作確認、問題の発見、再修正までを一貫して実行できることを目指す。

## 3. 設計原則

- **AI agent-first:** 人間向け GUI を前提とせず、機械から扱いやすい CLI、構造化出力、明確なエラーを提供する。
- **Non-intrusive by default:** 対象アプリケーションへの SDK の組み込みなしでも、起動・操作・画面取得が可能であること。
- **Optional instrumentation:** 詳細な内部状態の取得が必要な場合に限り、対象アプリケーション側の Debug Adapter を利用する。
- **Language-agnostic:** Odin を初期ユースケースとするが、特定のプログラミング言語や描画ライブラリに依存しないプロトコルを目指す。
- **Isolated execution:** ホストのデスクトップとは独立したディスプレイセッションを利用し、人間の操作と干渉しないようにする。
- **CLI-first:** MCP は追加の統合手段と位置付け、基本機能は MCP を必要としない設計とする。
- **Reproducibility:** 解像度、DPI、入力操作、テスト条件などを可能な範囲で固定し、CI や回帰テストで再現できるようにする。

## 4. アーキテクチャ

```mermaid
flowchart TD
    Agent[AI Coding Agent] -->|CLI / optional MCP| Core[scryport Core]
    Core --> Session[Session / Process Manager]
    Core --> Display[Display Backend]
    Core --> Input[Input Controller]
    Core --> Capture[Capture Engine]
    Core --> Protocol[Debug Protocol Client]
    Display --> App[Target Application]
    Session --> App
    Input --> App
    App --> Capture
    Protocol <-->|Optional IPC| Adapter[Debug Adapter]
    Adapter --- App
```

### 4.1 Desktop Harness（外部操作レイヤー）

対象アプリケーションの実装を変更することなく、OS およびウィンドウシステムを通じて操作する。

| コンポーネント | 責務 |
| --- | --- |
| Session / Process Manager | セッション生成、プロセス起動・停止、ログ取得、終了時のリソース解放 |
| Display Backend | 独立した仮想ディスプレイ、解像度設定、ウィンドウ情報取得 |
| Input Controller | マウス、キーボード、スクロール、ドラッグなどの入力操作 |
| Capture Engine | ディスプレイ全体またはウィンドウ単位のスクリーンショット取得 |
| Backend Interface | X11、Wayland、将来的な Windows/macOS 実装との差異を吸収 |

### 4.2 Desktop Debug Protocol（内部検査レイヤー）

対象アプリケーション側に任意で Debug Adapter を組み込むことで、外部からは取得できない内部状態を公開する。

このレイヤーは、独自レンダラーやカスタム UI に対する CDP に近い役割を持つ。ただし、汎用的な DOM やシーングラフを自動抽出できることは前提としない。公開する情報は、アプリケーションやフレームワークの Adapter が定義する。

### 4.3 Agent Integration

CLI を主要インターフェースとし、AI エージェントからの利用方法は AGENTS.md や SKILL.md に記載できるようにする。必要に応じて MCP サーバーを追加し、既存 CLI と同じ機能を公開する。MCP サーバーは [phase4.md](./phase4.md) §5 で定めた。

## 5. 想定される開発ワークフロー

1. AI エージェントがソースコードを変更・ビルドする。
2. 独立したディスプレイセッション内で対象アプリケーションを起動する。
3. ウィンドウの出現やアプリケーションの準備完了を確認する。
4. スクリーンショットを取得し、描画結果を視覚的に評価する。
5. マウス・キーボード操作を実行して、UI の挙動を確認する。
6. Debug Adapter が存在する場合、構造化された内部状態や描画メトリクスを取得する。
7. 期待する動作と比較し、必要に応じてソースコードを修正する。
8. 検証終了後にセッションを停止し、プロセスや一時ファイルを整理する。

## 6. CLI の構想

外部操作レイヤーの CLI（セッション管理、画面取得、入力、待機）は [phase1.md](./phase1.md) で確定した。

内部検査機能のコマンド（`inspect state` / `tree` / `node` / `metrics`、`wait adapter`、`wait frames`）は [phase2.md](./phase2.md) で定めた。

画像の比較（`compare`）と操作シーケンスの実行（`test`）、`wait stable --mask` は [phase3.md](./phase3.md) で定めた。

MCP サーバー（`mcp`）は [phase4.md](./phase4.md) で定めた。

ノードを指定した入力（`move`、`click`、`scroll` の `--node`）と、`inspect frame`、`inspect log`、`wait log`、`dispatch` は [phase5.md](./phase5.md) で定めた。

## 7. Debug Protocol の構想

トランスポート（JSON-RPC 2.0 と Unix Domain Socket）、ハンドシェイク、capability negotiation、および Phase 2 で実装するメソッド（`Application.getInfo`、`Runtime.getState`、`Scene.getTree`、`Scene.getNode`、`Renderer.getMetrics`、`Renderer.waitFrames`）は [phase2.md](./phase2.md) で定めた。`Renderer.captureFrame`、`Input.dispatchEvent`、`Log.subscribe` とその通知の形式は [phase5.md](./phase5.md) §6 で定めた。下表のうち残りの `Window.getBounds` は今後の案である（[phase5.md](./phase5.md) §3.2）。

| メソッド（案） | 機能 |
| --- | --- |
| `Application.getInfo` | アプリケーションと Adapter の情報取得 |
| `Window.getBounds` | ウィンドウの座標・サイズ取得 |
| `Renderer.captureFrame` | アプリケーション側の描画結果取得 |
| `Renderer.getMetrics` | FPS、フレーム時間、描画統計などの取得 |
| `Scene.getTree` | アプリケーションが公開するシーン構造の取得 |
| `Scene.getNode` | オブジェクトの属性・状態取得 |
| `Input.dispatchEvent` | アプリケーション側の入力イベント発行 |
| `Runtime.getState` | アプリケーション固有の状態取得 |
| `Log.subscribe` | ログイベントの購読（通知 `Log.entryAdded`） |

すべての Adapter に全メソッドの実装を要求するのではなく、対応しているメソッドを接続時に交換する（capability negotiation）。外部操作レイヤーで得られる情報と Adapter が提供する情報は区別する。

例として、3D グラフ可視化アプリケーションが `Scene.getTree` に対して次のような構造を返すことを想定する。

```json
{
  "nodes": [
    {
      "id": "node-1",
      "type": "graph_node",
      "label": "main.go",
      "position": [0.0, 1.5, 2.0],
      "visible": true,
      "selected": false
    }
  ]
}
```

これは構想段階の結果データ例である。正式な形は [phase2.md](./phase2.md) §5.4 で定めた。

## 8. 初期ユースケース

Odin で実装される 3D ソースコードグラフ可視化アプリケーションなど、独自のレンダラーを持つアプリケーションを想定する。

| 検査方法 | 検査対象の例 |
| --- | --- |
| 視覚的検査 | ノードの重なり、文字の視認性、配色、レイアウト、描画崩れ |
| 構造的検査 | ノード座標、エッジ接続、選択状態、カメラ位置、可視性 |
| 操作検査 | ノード選択、カメラ移動、ズーム、ウィンドウのリサイズ |
| 性能検査 | FPS、フレーム時間、描画回数など、Adapter が提供できる指標 |

スクリーンショットによる視覚的評価だけでなく、構造化された情報を利用することで、状態検査の精度向上や画像解析の回数削減を期待する。

## 9. 技術スタックの候補

Phase 1 の技術選定（Rust、Linux、X11 / Xvfb、XTEST、ソフトウェアレンダリング、Nix flakes）は [phase1.md](./phase1.md) で確定した。Phase 2 の技術選定（Unix Domain Socket、JSON-RPC 2.0、Odin ネイティブの Adapter）は [phase2.md](./phase2.md) で確定した。Phase 3 は新しい技術を加えていない（[phase3.md](./phase3.md) P3-D2）。Phase 4 では次のとおり決めた（[phase4.md](./phase4.md)）。

| 項目 | 決定 |
| --- | --- |
| 他言語の Adapter | C ABI（C11 のヘッダとソース。[phase4.md](./phase4.md) P4-D9） |
| AI 統合 | CLI に加え、stdio の MCP サーバー（[phase4.md](./phase4.md) P4-D3、P4-D4） |

Phase 5 は新しい技術を加えていない（[phase5.md](./phase5.md) P5-D2）。

Wayland ネイティブアプリケーションや GPU アクセラレーションが必要なアプリケーションへの適合性は、Phase 1 の事前検証の結果を踏まえて調査する。

## 10. セキュリティと実行時の考慮事項

- Debug Adapter は原則として開発・テストビルドでのみ有効化し、本番ビルドへの露出を防止する。
- IPC はローカルアクセスを前提とし、ソケットの権限やセッション間の分離を検討する。
- 仮想ディスプレイによる GUI の分離と、プロセス・ファイルシステム・ネットワークのセキュリティ隔離は別の問題として扱う。
- スクリーンショット、ログ、内部状態に機密情報が含まれる可能性を考慮する。

## 11. 暫定ロードマップ

| Phase | 内容 | 到達目標 |
| --- | --- | --- |
| 1 — Desktop Harness（[仕様](./phase1.md)） | Linux 上の仮想ディスプレイ、プロセス管理、画面取得、入力操作 | 対象アプリケーションを変更せず、AI エージェントが一連の GUI 操作を実行できる |
| 2 — Debug Protocol（[仕様](./phase2.md)） | IPC、プロトコル設計、Odin Adapter | 外部操作に加えて、対象アプリケーションの内部状態を取得できる |
| 3 — Visual Testing（[仕様](./phase3.md)） | 画像差分、操作シーケンス、回帰テスト、CI 連携 | 再現可能な GUI 検証を自動化できる |
| 4 — Extension（[仕様](./phase4.md)） | MCP サーバー、C ABI の Debug Adapter（Wayland と他 OS は未着手） | CLI に加えて MCP からも操作でき、Odin 以外の言語のアプリにも Debug Adapter を組み込める |
| 5 — Protocol Extension（[仕様](./phase5.md)） | ノードを指定した入力、Debug Protocol の拡張（フレームの取得、ログの購読、入力イベント）、Phase 4 の残課題 | Adapter を組み込んだアプリを、ノードの ID で操作し、アプリが描いたフレームとログを得て、X を通さずに入力を渡せる |

## 12. 今後の検討事項

Phase 1〜5 で決定した事項を除き、少なくとも以下を調査・議論する。

- 既存の GUI 自動化ツール、ヘッドレスコンポジタ、アクセシビリティ API、GPU デバッガー、AI 向けデスクトップ操作基盤との比較と差別化。
- GPU アクセラレーション、Vulkan、ヘッドレス Wayland への対応。
- Debug Protocol のログ以外のイベント通知と、アプリ独自メソッドの呼び出し（ログの通知と画像の転送は [phase5.md](./phase5.md) で定めた）。
- 言語ごとの Adapter の実装コストと、言語別の薄いラッパーの要否（C ABI の Adapter は [phase4.md](./phase4.md) で定めた）。
- アクセシビリティツリーと独自シーングラフの共通化の可否、フレームワーク固有の拡張方法。
- 時刻と乱数シードの制御、システムのフォントで文字を描くアプリでの描画環境の再現性（画像比較の許容誤差とアニメーションの扱いは [phase3.md](./phase3.md) で定めた）。
- AI エージェントへの画像・構造化データの受け渡し、操作回数やトークン消費の評価。
- 配布方式とライセンス。

## 13. 現時点でのスコープ

本書は実装仕様書ではなく、構想の記録である。初期段階では、特定のレンダラーへの対応、全 OS 対応、独自コンポジタの開発、完全な GUI 構造の自動抽出、汎用 GPU デバッガーの実装などを確約しない。

まずは Phase 1 で外部操作レイヤーを実現し、その上で任意の内部検査プロトコルがもたらす価値を検討する。
