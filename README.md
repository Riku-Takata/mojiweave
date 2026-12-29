# MojiWeave — ローカル完結・自分専用に育つ macOS / Windows ネイティブ AI-IME

**MojiWeave** は、CapsLock などのモード切り替えを廃止し、ローマ字入力のままローカル LLM（Ollama / `llama-server`）で日本語・英語・カタカナ・顔文字・絵文字をシームレスに織り上げる、Rust + InputMethodKit (Swift) / TSF (COM DLL) 製のクロスプラットフォーム IME です。

使うほどあなた自身の語彙・文体・書き癖をローカルに蓄積し、Mac・Windows 間で同期しながら、将来的に自分専用の LoRA 変換モデルへと育てていくことができます。

> **コンセプト：クラウドに全打鍵を送らず、自分のマシンだけで「自分専用の IME」を育てる**
> - すべての推論・辞書・確定ログ・スニペットは **自分の PC（＋自宅/サブ機 GPU サーバー）内で完結**。
> - 普段どおりタイピングするだけで、SQLite（WAL）に **SFT / DPO（選好学習）データ** が場面別（`coding` / `research` / `note` / `chat` / `general`）に自動蓄積されます。
> - Mac と Windows の複数端末を使っている場合も、Tailscale 経由のサブ機ハブで学習語彙と学習ログを自動同期できます。

---

## 現在の全体構成（アーキテクチャ）

1 台の PC でも動作しますが、現在の推奨・標準構成は **Mac / Windows のクライアント端末 ＋ サブ機 GPU サーバー（Tailscale 経由 HTTPS）** です。

```text
[  macOS  ] AiIme.app (InputMethodKit / Swift)   ── Unix Socket ──┐
            └ カスタム NSPanel 候補ウィンドウ                       │
[ Windows ] ai_ime_tip.dll (TSF COM DLL / Rust)  ── Named Pipe  ──┼─▶ [ ime-engine (Rust) ]
                                                                  │     ・0ms かな / 英字プレビュー
                                                                  │     ・非同期ライブ漢字変換 & 先読みキャッシュ
                                                                  │     ・ローカル辞書 (JMdict / JMnedict / 絵文字・顔文字)
                                                                  │     ・ローカル専用プライベートスニペット
                                                                  │     ・学習プロファイル (user_profile.json / CRDT)
                                                                  │     ・SQLite WAL (commits / preferences)
                                                                  ▼  Tailscale HTTPS (または localhost)
                                                       [ サブ機 GPU サーバー / ローカル ]
                                                       ├─ Ollama (gemma4:12b, keep_alive: 5m, 先読みロード)
                                                       ├─ llama-server (zenz-v3.2-small, ~40ms 高速変換)
                                                       └─ ime-engine --sync-server (Mac ⇔ Win 学習データ同期ハブ)
```

- **サブ機 GPU サーバー構成のメリット**:
  - メイン PC（Mac / Windows）は軽量なフロントエンドと常駐エンジンのみで動作し、CPU / メモリ負荷が極めて低い。
  - サブ機の Ollama は `keep_alive: "5m"` で無操作時に **VRAM を自動解放** し、入力開始時に裏で自動プリロードするため、研究や画像処理など他の GPU 作業と両立できます。
  - （任意）`zenz-v3.2-small`（VRAM 約 0.3 GB）を併用すると、約 40ms の超高速かな漢字変換とライブ変換が有効になります。
- **1 台構成（最小構成）**:
  - 同一 PC 上の `http://127.0.0.1:11434/api/chat`（Ollama）に接続するだけでそのまま動作します。

---

## 主な機能（変換イメージ）

| 入力（モード切替なし） | 動作・変換結果 | 特徴 |
|---|---|---|
| `kyouhaiitenkidesu.` *(Space なし)* | **`今日はいい天気です。`** | 非同期ライブ漢字変換（遅延 0ms プレビュー） |
| `rustdeimewotsukuru` + `Space` | **`Rustで\|IMEを\|作る`** | 日英混在＋文節自動分割（`←`/`→` で文節単位修正） |
| `deta-bunnseki` + `Space` | **`データ分析`** | 長音・タイポの自動補正 |
| `comit` + `Space` | **`commit`** | 英単語タイポ自動補正 |
| `ime` / `vram` / `qgis` | **`IME` / `VRAM` / `QGIS`** | 小文字で打った技術略語を崩さず自動保護 |
| `gomen` + `Space` | **`🙇` / `m(_ _)m` / `🙏`** | Google Mozc 由来の顔文字 366 種 ＋ 絵文字 1,925 種内蔵 |
| 変換失敗 → `Esc` → 手動分割確定 | **次回から自動で 1 位に表示** | ショートカット不要の自動学習 |

---

## キー操作チートシート

| 操作 | 動作 |
|---|---|
| 通常入力 | 0ms リアルタイム「かな／英字」自動プレビュー（Shift 大文字混在対応）＋ ライブ漢字変換 |
| `Space` | 文脈・アプリ名・ウィンドウタイトル付き AI 変換（カスタム候補ポップアップ表示） |
| 変換前の `Tab` | 人名辞書で検索。姓と名の候補があれば左右（`←`/`→`）で切り替え |
| `←` / `→` | 複数文節のフォーカス移動（選択中文節に太い下線） |
| `Space` / `↓` / `↑` | 選択中文節の候補切り替え（8 件以上は自動ページ送り） |
| `1` 〜 `7` / マウスクリック | 現在ページの候補を一発選択・確定 |
| `Enter` | 変換結果を確定（変換後そのまま次の文字を打ち始めても自動確定） |
| `Backspace` | かな 1 文字単位で削除 |
| `Shift + Space` | 未確定なし時：**全角スペース（`　`）** ／ 未確定あり時：変換せず半角スペース挿入 |
| `Ctrl + Backspace` | **直前の確定を取り消し（アンドゥ）** して未確定状態へ復元 |
| `Esc` | 変換キャンセル |

---

## 読みと人名変換・ローカル辞書

### ローマ字入力ルール
- `nn` は後ろに母音や `y` が続いても常に「ん」を確定します（`hannei` →「はんえい」、`konnnichiha` →「こんにちは」）。
- `nya` は「にゃ」、`nnya` は「んや」、`nnnya` は「んにゃ」です（`konnyaku` →「こんやく」、`konnnyaku` →「こんにゃく」）。
- `kanji` のように次が通常の子音なら、`n` は 1 つで「ん」になります。

### 人名変換（`Tab`）
- `Space` の通常変換でも著名人等のフルネームや一般語の同音異義語を補完します。
- 姓名を組み合わせて変換したいときは読みを入力し、変換前に `Tab` を押します。`↑`/`↓` で姓を選び、`→` で名へ移り、`↑`/`↓` で選んで `Enter` で確定します（数字キーやクリックでは選択後に次の文節へ進み、最後の文節で確定）。
- 姓名分割は合計 4〜16 文字・各 2 文字以上で姓の最長一致を採用します。なお `Tab` は秘密入力モードではありません。

### 辞書の導入と更新（JMdict / JMnedict）
- **macOS**: `./macos/build-and-install.sh` が初回に Python 3 で辞書を取得し、端末内で `data/lexicon.tsv` を生成します。自動取得を省く場合は `MOJIWEAVE_DOWNLOAD_LEXICON=0` を指定します（辞書なしでも通常変換は動作します）。更新時は `python3 scripts/build_lexicon.py` 後に再インストールします。
- **Windows**: リポジトリ直下で `python scripts/build_lexicon.py` を実行後、エンジンを再起動します。
- 取得済みの `JMdict_e.gz` と `JMnedict.xml.gz` がある場合は `--source-dir` で指定できます。

> `data/lexicon.tsv` は [JMdict](https://www.edrdg.org/jmdict/j_jmdict.html) と [JMnedict](https://www.edrdg.org/enamdict/enamdict_doc.html) からの派生データ（Git 管理外）です。原辞書の著作権は Electronic Dictionary Research and Development Group に帰属し、[EDRDG の利用条件](https://www.edrdg.org/edrdg/licence.html) と [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/) が適用されます。

---

## セットアップ

### 1. 設定ファイル（`ai-ime.local.json`）

`ai-ime.example.json` をコピーして `ai-ime.local.json`（`.gitignore` 対象）を作成します。

**1 台完結（ローカル Ollama）の例:**
```json
{
  "llm_url": "http://127.0.0.1:11434/api/chat",
  "llm_model": "gemma4:12b",
  "zenz_url": "http://127.0.0.1:8081/v1/completions",
  "timeout_ms": 8000
}
```

**サブ機 GPU サーバー ＋ Tailscale 同期ハブ構成の例:**
```json
{
  "llm_url": "https://<sub-host>.ts.net:11434/api/chat",
  "llm_model": "gemma4:12b",
  "zenz_url": "https://<sub-host>.ts.net:8081/v1/completions",
  "timeout_ms": 8000,
  "sync_url": "https://<sub-host>.ts.net:8082",
  "sync_token": "YOUR_SECRET_TOKEN",
  "device_id": "macbook-pro"
}
```

- `zenz_url` を使わない場合は `""` または `"off"` にします。
- `sync_url` を省略または `"off"` にすると同期は無効のまま動作します。
- 環境変数（`AI_IME_LLM_URL` / `AI_IME_LLM_MODEL` / `AI_IME_ZENZ_URL` / `AI_IME_SYNC_URL` / `AI_IME_SYNC_TOKEN` / `AI_IME_DEVICE_ID` / `AI_IME_SYNC_INTERVAL_SECS`）でも上書きできます。

---

### 2. macOS セットアップ（InputMethodKit）

#### 前提条件
- macOS 13+ / Xcode Command Line Tools（`swiftc`）
- Rust ツールチェーン（`rustup` / `cargo`）
- Python 3（初回辞書ビルド用）

> **推奨クローン先**: 後述の LaunchAgent 自動同期（`auto-sync`）を使う場合、macOS の TCC 保護を避けるため `~/Documents` 外（例: `~/mojiweave`）にクローンすることを推奨します。

#### ビルド・インストール
```bash
# 1. 設定ファイルを作成
cp -n ai-ime.example.json ai-ime.local.json

# 2. Rust エンジン + Swift InputMethodKit (.app) のビルド & LaunchAgent 登録
chmod +x ./macos/build-and-install.sh
./macos/build-and-install.sh
```

「システム設定 → キーボード → テキスト入力 → 入力ソース → 編集 → +」から **MojiWeave** を追加してください（候補に出ない場合は一度ログアウトして再ログインします）。

#### macOS の配置先と設定反映
- 実行ファイル・設定・データ一式は `~/Library/Application Support/MojiWeave/` に配置されます（旧版 `Minamo` フォルダがある場合は初回インストール時に自動移行）。
- 初回のみリポジトリの `ai-ime.local.json` がコピーされます。以降はインストール先の設定を編集し、以下で反映します：
  ```bash
  launchctl kickstart -k "gui/$(id -u)/com.aiime.engine"
  ```

---

### 3. Windows セットアップ（TSF COM DLL）

#### 前提条件
- Windows 10 / 11 (x64)
- Rust ツールチェーン（`rustup` / `cargo`）＋ Visual Studio Build Tools（C++ ワークロード）

#### ビルド・TSF 登録・常駐起動
```powershell
# 1. ビルド
cargo build --release

# 2. AppContainer（Windows 検索窓・WinUI3 等）からの読み込み権限付与 & COM/TSF 登録（管理者 PowerShell）
icacls ".\target\release" /grant "*S-1-15-2-1:(OI)(CI)(RX)" /grant "*S-1-15-2-2:(OI)(CI)(RX)"
regsvr32.exe "$PWD\target\release\ai_ime_tip.dll"
# ※ 解除: regsvr32.exe /u "$PWD\target\release\ai_ime_tip.dll"

# 3. 常駐エンジン起動（バックグラウンド・ウィンドウ非表示）
powershell -ExecutionPolicy Bypass -File .\scripts\start-engine.ps1

# 4. ログイン時自動起動の登録（解除は uninstall-startup.ps1）
powershell -ExecutionPolicy Bypass -File .\scripts\install-startup.ps1
```

---

### 4. プライベートスニペット（任意・完全ローカル）

エンジン初回起動時に生成される `personal_snippets.json`（`.gitignore` 対象）にメールアドレス・所属・住所などを登録しておくと、**LLM への送信・学習ログ記録・端末間同期から自動除外**されたうえで 0ms でローカル変換できます（ファイル保存だけで自動リロード）。

---

## マルチデバイス運用（同期ハブ & Auto-Sync）

### 1. Mac / Windows 間の学習データ同期（Tailscale サブ機ハブ）

サブ機を同期ハブにすることで、外部クラウドを使わずに Mac と Windows の学習データを自動共有できます。

- **変換学習（`user_profile.json`・双方向）**: 端末別カウント（CRDT）でマージするためオフライン復帰後も競合せず、変換時はローカルメモリ参照のまま 0ms で動作します。
- **学習ログ（`commits` / `preferences`・端末 → サブ機集約）**: 各端末の SQLite から未送信分を冪等にサブ機へ集約し、サブ機上で全端末分の `--export-sft` / `--export-dpo` を実行できます。
- **プライバシー保護**: `personal_snippets.json` の登録値は同期前に自動除外されます。

**サブ機（ハブ）側の起動例:**
```powershell
.\target\release\ime-engine.exe --sync-server --bind 127.0.0.1:8082 --token "YOUR_SECRET_TOKEN"
tailscale serve --bg --https=8082 http://127.0.0.1:8082
```

### 2. リポジトリ自動最新化（Auto-Sync）

Mac・Windows 双方で開発・利用する場合、`main` ブランチがクリーンな状態のときだけ 5 分ごとに `origin/main` を fast-forward 取得し、変更があった場合のみ自動で再ビルド・エンジン再起動を行うスクリプトを用意しています（作業ブランチ滞在中や未コミット変更がある間は自動スキップ）。

- **macOS（LaunchAgent）**:
  ```bash
  chmod +x ./macos/auto-sync.sh ./macos/install-auto-sync.sh ./macos/uninstall-auto-sync.sh
  ./macos/install-auto-sync.sh
  # 解除: ./macos/uninstall-auto-sync.sh
  ```
  - ログ出力先: `~/Library/Application Support/MojiWeave/logs/auto-sync.log`
- **Windows（タスクスケジューラ）**:
  ```powershell
  powershell -ExecutionPolicy Bypass -File .\scripts\install-auto-sync.ps1
  # 解除: powershell -ExecutionPolicy Bypass -File .\scripts\uninstall-auto-sync.ps1
  ```
  - ログ出力先: `logs/auto-sync.log`（`target/auto-sync-staging` で事前ビルドしてから差し替えるため停止時間を最小化）

---

## CLI ユーティリティ ＆ LoRA / DPO 学習データ出力

普段どおり入力するだけで、`data/ai_ime.db`（SQLite WAL）に確定履歴（`commits`）と AI 候補の却下ペア（`preferences`）が自動蓄積されます。

| コマンド | 用途 |
|---|---|
| `ime-engine --stats` | 蓄積件数・ドメイン別内訳・頻出語彙を確認（お試し LoRA 目安: 500 件 / 本番目安: 2,000 件） |
| `ime-engine --export-sft [path]` | 重複間引き済みの SFT 学習用 JSONL を出力（Unsloth QLoRA 対応） |
| `ime-engine --export-dpo [path]` | DPO 選好学習用 JSONL（`prompt` / `chosen` / `rejected`）を出力 |
| `ime-engine --report` | 個人情報・ホスト名・トークンをマスクした環境診断サマリーを出力（Issue 報告用） |
| `ime-engine --sync-server [--bind ADDR] [--token TOKEN]` | Tailscale ハブ用の学習データ同期サーバーを起動 |

**実行パス例:**
- **macOS**: `"$HOME/Library/Application Support/MojiWeave/ime-engine" --stats`
- **Windows**: `.\target\release\ime-engine.exe --stats`

> **データの取り扱いについて**: `data/ai_ime.db`・`data/training_log.jsonl`・`user_profile.json`・`logs/` はローカルに平文で保存されます。変換や先読みでは入力文字列・直前文脈・アプリ名・学習済み語彙が設定先の推論サーバーへ送られます（ローカル完結にしたい場合は接続先を `127.0.0.1` に設定してください）。

---

## トラブルシューティング・不具合報告

### 不具合報告（GitHub Issues）
動作エラーや変換不具合を見つけた場合は、[GitHub Issues](https://github.com/Riku-Takata/mojiweave/issues) からご報告ください。

- **AI エージェント経由で報告する場合（推奨）**: リポジトリ直下の [AGENTS.md](AGENTS.md) にプライバシー保護ルールと報告手順を定義しています。お使いのエージェントに「この不具合を `AGENTS.md` に従って Issue 報告して」と伝えるだけで、`ime-engine --report` 付きの安全な Issue を起票できます。
- **手動で報告する場合**: `ime-engine --report` の出力を Issue に貼り付けてください（ホスト名・トークン・打鍵履歴は自動マスクされます）。

### オプトイン詳細診断（Windows の青い円・変換失敗の調査）
詳細診断ログ（`logs/diagnostics.jsonl`）は初期状態でオフです。Windows で待機カーソル（青い円）や変換失敗の原因を追跡したい場合、リポジトリ直下の PowerShell で以下を実行します（エンジンが再起動するため、先に入力を確定してください）。

```powershell
cargo build --release --locked -p ime-engine
New-Item -ItemType Directory -Force logs
New-Item -ItemType File -Force logs/diagnostics.enabled
.\scripts\start-engine.ps1
Get-Content logs/diagnostics.jsonl -Tail 30 -Wait
```

- 表示終了は `Ctrl+C`、収集停止は `Remove-Item logs/diagnostics.enabled` 後に `.\scripts\start-engine.ps1` を再実行します（exe が上書きできない場合は先に `.\scripts\stop-engine.ps1` を実行）。
- 記録内容: `started`（起動確認）、`cursor_start` / `cursor_end`（約 500ms 間隔の `appstarting` / `wait` 観測）、`processes`（直前約 5 秒間〜表示中の新規実行ファイル名・最大 32 件）、`request`（`segmented` / `zenz` / `alternatives` / `prefetch` / `live_zenz` / `warmup` の所要時間・結果・HTTP ステータス）、`conversion`（`kana_fallback` / `cache_hit`）。
- 入力文・候補本文・ウィンドウタイトル・コマンドライン・URL・認証情報は保存されませんが、実行ファイル名が含まれるため共有前に確認してください。約 2 MiB ごとに `logs/diagnostics.previous.jsonl` へローテーションし、直近 2 世代を保持します。

---

## リポジトリ構成

```text
.
├── crates/
│   ├── ime-engine/     # クロスプラットフォーム Rust エンジン (ローマ字・辞書・LLM/Zenz・SQLite・同期ハブ)
│   ├── protocol/       # IPC プロトコル (Windows Named Pipe / macOS Unix Socket, NDJSON)
│   └── ime-tip/        # Windows TSF COM DLL フロントエンド (Rust)
├── macos/              # macOS InputMethodKit フロントエンド (Swift / カスタム NSPanel) & Auto-Sync
├── scripts/            # Windows 登録・常駐・Auto-Sync スクリプト & 辞書生成 (build_lexicon.py)
├── data/               # 顔文字・絵文字 TSV（lexicon.tsv / ai_ime.db はローカル生成・Git 管理外）
├── AGENTS.md           # AI エージェント向け開発・同期・Issue 報告プロトコル
└── ai-ime.example.json # 設定テンプレート
```

---

## ライセンス・謝辞

- 本プロジェクトのソースコードは [MIT License](LICENSE) の下で公開しています。
- `data/emoticon.tsv` および `data/emoji_data.tsv` は [google/mozc](https://github.com/google/mozc)（BSD-3-Clause License）のオープンソース辞書データを利用しています。
- ローカル辞書（`data/lexicon.tsv`）の生成元データには [EDRDG](https://www.edrdg.org/) の JMdict / JMnedict（CC BY-SA 4.0）を利用しています。
