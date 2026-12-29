# MojiWeave — ローカル完結・自分専用に育つ Windows / macOS ネイティブ AI-IME

**MojiWeave** は、CapsLock などのモード切り替えを廃止し、ローマ字入力のままローカル LLM（Ollama / `llama-server`）で日本語・英語・カタカナ・顔文字・絵文字をシームレスに織り上げる、Rust + TSF / InputMethodKit 製のクロスプラットフォーム IME です。
使うほどあなた自身の語彙・文体・書き癖をローカルに蓄積し、自分専用の変換モデルへと育てていきます。

> **コンセプト：クラウドに全打鍵を送らず、自分のマシンだけで「自分専用のIME」を育てる**
> - すべての推論・辞書・確定ログは **自分のPC（＋自宅/サブ機 GPU サーバー）内で完全完結**。
> - 普段どおりタイピングするだけで、SQLite に **SFT / DPO（選好学習）データ** がアプリ・場面別（`coding` / `research` / `note` / `chat`）に自動蓄積され、将来的に自分専用の LoRA ファインチューニングモデルへ育てることができます。

---

## 青い円と変換失敗を調べる

診断は初期状態でオフです。Windows ではリポジトリ直下の PowerShell で以下を実行します。エンジンが再起動するので、先に入力を確定してください。

```powershell
cargo build --release --locked -p ime-engine
# ビルド成功後に実行
New-Item -ItemType Directory -Force logs
New-Item -ItemType File -Force logs/diagnostics.enabled
.\scripts\start-engine.ps1
Get-Content logs/diagnostics.jsonl -Tail 30 -Wait
```

表示を終了するには Ctrl+C を押します。収集を止めるには `Remove-Item logs/diagnostics.enabled` を実行し、再度 `.\scripts\start-engine.ps1` を実行します。実行中の exe をビルドで上書きできない場合は、先に `.\scripts\stop-engine.ps1` で停止してください。

- `ts_ms` は Unix 時刻（ミリ秒）です。`started` で起動を確認できます。Windows では標準の矢印付き青い円（`appstarting`）と待機カーソル（`wait`）を約500ミリ秒ごとに確認し、`cursor_start` と `cursor_end` に記録します。
- `processes` は表示直前の約5秒間と表示中に新たに観測した実行ファイル名です。観測時刻は `observed_ms` です。1回の確認につき最大32件で、短命なプロセスや独自カーソルを見逃すことがあります。時刻の一致だけでは原因を断定できません。`monitor_error` は観測の失敗です。
- `request` は変換（`segmented`、`zenz`）、追加候補（`alternatives`）、先読み（`prefetch`、`live_zenz`）、試行変換（`warmup`）の終了時刻、所要時間（`elapsed_ms`）、結果を示します。`http_error` の場合は HTTP ステータスも確認できます。`conversion` の `kana_fallback` は変換候補が得られずひらがなに戻った場合、`cache_hit` はキャッシュを使った場合です。

診断ファイルには入力文、候補の本文、ウィンドウタイトル、コマンドライン、URL、認証情報を保存しません。実行ファイル名が含まれるため共有前に確認してください。約2 MiB ごとに `logs/diagnostics.previous.jsonl` に切り替え、直近2世代を保持します。書き込みが追いつかない場合はイベントを破棄します。既存の学習データや標準出力の扱いは変わりません。

## 何ができるか（変換イメージ）

| 入力（モード切替なし） | 動作・変換結果 | 特徴 |
|---|---|---|
| `kyouhaiitenkidesu.` *(Spaceなし)* | **`今日はいい天気です。`** | 非同期ライブ漢字変換（遅延 0ms） |
| `rustdeimewotsukuru` + `Space` | **`Rustで\|IMEを\|作る`** | 日英混在＋文節自動分割（`←/→` で文節単位修正） |
| `deta-bunnseki` + `Space` | **`データ分析`** | 長音・位置ミスタイプの自動補正 |
| `comit` + `Space` | **`commit`** | 英単語タイポ自動補正 |
| `ime` / `vram` / `qgis` | **`IME` / `VRAM` / `QGIS`** | 小文字で打った技術略語を崩さず自動保護 |
| `gomen` + `Space` | **`🙇` / `m(_ _)m` / `🙏`** | Google Mozc 公式の顔文字 366種 ＋ 絵文字 1,925種内蔵 |
| 変換失敗 → `Esc` → 手動分割確定 | **次回から自動で1位に表示** | ショートカット不要のゼロ手間自動学習 |

---

## キー操作チートシート

| 操作 | 動作 |
|---|---|
| 通常入力 | 0ms リアルタイム「かな／英字」自動プレビュー（Shift 大文字混在対応）＋ ライブ漢字変換 |
| `Space` | 文脈・アプリ名・ウィンドウタイトル付き AI 変換（複数候補ポップアップ表示） |
| 変換前の `Tab` | 人名辞書で検索。姓と名の候補があれば左右で切り替え |
| `←` / `→` | 複数文節のフォーカス移動（選択中文節に太い下線） |
| `Space` / `↓` / `↑` | 選択中文節の候補切り替え（8件以上は自動ページ送り） |
| `1` 〜 `7` / マウスクリック | 現在ページの候補を一発選択・確定 |
| `Enter` | 変換結果を確定（変換後そのまま次の文字を打ち始めても自動確定） |
| `Backspace` | かな1文字単位で削除 |
| `Shift + Space` | 未確定なし時：**全角スペース（`　`）** ／ 未確定あり時：変換せず半角スペース挿入 |
| `Ctrl + Backspace` | **直前の確定を取り消し（アンドゥ）** して未確定状態へ復元 |
| `Esc` | 変換キャンセル |

---

## 読みと人名の変換

`nn` は後ろに母音や `y` が続いても常に「ん」を確定します（`hannei` →「はんえい」、`konnnichiha` →「こんにちは」）。
`nya` は「にゃ」、`nnya` は「んや」、`nnnya` は「んにゃ」です。
`konnyaku` は「こんやく」、`konnnyaku` は「こんにゃく」と入力できます。
`kanji` のように次が通常の子音なら、n は1つで「ん」になります。

- `Space` で通常変換します。辞書にある著名人などのフルネームを優先し、単文節には一般語の同音異義語や人名候補を補います。
- 姓名を組み合わせるときは読みを入力し、変換前に `Tab` を押します。`↑↓` で姓を選び、`→` で名に移り、`↑↓` で選んで `Enter` で確定します。数字キーやクリックでは選択後に次の文節に進み、最後の文節で確定します。
- 姓名の分割は合計4～16文字で各2文字以上、姓が最長の一致を採用します。区切りが違う場合は姓・名を別々に変換できます。辞書検索は端末内で行います。通常の先読み、AI変換、確定履歴の学習と推論への利用は従来どおりです。Tabは秘密入力モードではありません。

### 辞書の導入と更新

macOS の `./macos/build-and-install.sh` は初回に Python 3 で辞書を取得し、端末内で索引を作成します。自動取得を省くには `MOJIWEAVE_DOWNLOAD_LEXICON=0` を指定します。取得できなくても通常の変換は使えます。

Windows ではリポジトリ直下で `python scripts/build_lexicon.py` を実行後、エンジンを再起動します。Mac で更新する場合は `python3 scripts/build_lexicon.py` の後にインストールスクリプトを再実行します。取得済みの `JMdict_e.gz` と `JMnedict.xml.gz` があれば `--source-dir` で両ファイルのディレクトリを指定できます。

`data/lexicon.tsv` は [JMdict](https://www.edrdg.org/jmdict/j_jmdict.html) と [JMnedict](https://www.edrdg.org/enamdict/enamdict_doc.html) の読みと表記を抽出・分類し、優先度や人名内の出現頻度で並べ替えた派生データです。原辞書の著作権は Electronic Dictionary Research and Development Group に帰属します。[EDRDG の利用条件](https://www.edrdg.org/edrdg/licence.html) と [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/) が適用されます。生成物は Git 管理外です。

## 推奨構成（1台PC でも、サブ機 GPU サーバーでも動作）

### パターンA：サブ機 GPU サーバー構成（おすすめ・研究/作業と両立）
- **メインPC（Windows）**: 極薄の TSF DLL ＋ 軽量常駐エンジン（CPU/メモリ負荷ほぼゼロ）
- **サブ機（GPU搭載PC / Tailscale 等で接続）**:
  - **Ollama**（`keep_alive: "5m"`）：無操作5分で **VRAM を 0 GB へ自動解放**。こちらで1文字目を打った瞬間に裏で自動先読みロードするため、研究や画像処理などの GPU 作業と衝突しません。
  - **（任意）`zenz-v3.2-small`**（`llama-server` / VRAM 約 0.3 GB）：40ms 級の超高速かな漢字変換＆ライブ変換を担当。

### パターンB：1台のPC構成（最小構成）
- 同一PC上の `http://127.0.0.1:11434/api/chat`（Ollama）に接続するだけでそのまま動作します。

---

## アーキテクチャ

```text
[ Windows ] ai_ime_tip.dll (TSF COM DLL / Rust) ── Named Pipe ───────┐
[  macOS  ] AiIme.app (InputMethodKit / Swift)  ── Unix Socket ──────┼─▶ [ ime-engine (Rust) ]
                                                                     │     ・0ms かな/英字プレビュー
                                                                     │     ・ライブ変換 & 先読みキャッシュ
                                                                     │     ・SQLite (commits / DPO)
                                                                     │     ・プライベートスニペット
                                                                     ▼
                                                          [ ローカルLLMサーバー ]
                                                          (Ollama / llama-server)
```

---

## セットアップ

### 前提条件
- Windows 10 / 11 (x64)
- Rust ツールチェーン（`rustup` / `cargo`）＋ Visual Studio Build Tools（C++ ワークロード）
- ローカル LLM サーバー（[Ollama](https://ollama.com/) または `llama.cpp` の `llama-server`）

### 1. 設定ファイルの作成
`ai-ime.example.json` をコピーして `ai-ime.local.json`（`.gitignore` 対象）を作成します：

```json
{
  "llm_url": "http://127.0.0.1:11434/api/chat",
  "llm_model": "gemma4:12b",
  "zenz_url": "http://127.0.0.1:8081/v1/completions",
  "timeout_ms": 8000
}
```
※ `zenz_url` を使わない場合は `""` または `"off"` にしてください。環境変数（`AI_IME_LLM_URL` / `AI_IME_LLM_MODEL` / `AI_IME_ZENZ_URL`）でも上書きできます。

### 2. ビルド
```powershell
cargo build --release
```

### 3. TSF DLL の登録（管理者権限の PowerShell）
```powershell
# AppContainer（Windows検索窓・WinUI3等）からの読み込み権限を付与
icacls ".\target\release" /grant "*S-1-15-2-1:(OI)(CI)(RX)" /grant "*S-1-15-2-2:(OI)(CI)(RX)"

# COM / TSF 登録
regsvr32.exe "$PWD\target\release\ai_ime_tip.dll"
```
※ 解除する場合は `regsvr32.exe /u "$PWD\target\release\ai_ime_tip.dll"` を実行します。

### 4. 常駐エンジンの起動・ログイン自動起動
```powershell
# バックグラウンドでデタッチ起動（黒いウィンドウは出ません）
powershell -ExecutionPolicy Bypass -File .\scripts\start-engine.ps1

# Windows ログイン時の自動起動を登録（解除は uninstall-startup.ps1）
powershell -ExecutionPolicy Bypass -File .\scripts\install-startup.ps1
```

### 5. プライベートスニペット（任意・完全ローカル）
エンジン初回起動時に生成される `personal_snippets.json`（`.gitignore` 対象）にメールアドレスや所属などを書くと、LLM へ一切送信せず 0ms でローカル変換できます（保存するだけで自動リロード）。

---

## macOS セットアップ（InputMethodKit）

### 前提条件
- macOS 13+ / Xcode Command Line Tools（`swiftc`）
- Rust ツールチェーン（`rustup` / `cargo`）

### ビルド・インストール（1コマンド）
```bash
# 1. 設定ファイルを作成（サブ機やローカルOllamaのURLを記入）
cp -n ai-ime.example.json ai-ime.local.json

# 2. Rustエンジン + Swift InputMethodKit (.app) のビルド & LaunchAgent 自動起動登録
chmod +x ./macos/build-and-install.sh
./macos/build-and-install.sh
```
「システム設定 → キーボード → テキスト入力 → 入力ソース → 編集 → +」から **MojiWeave** を追加してください。候補に出ない場合はログアウトして再ログインします。入力ソースを切り替え、テキストエディットで `ka` と打つと「か」が表示されます。

### macOS の設定と学習データ
インストール先は `~/Library/Application Support/MojiWeave/` です。旧版の `Minamo` フォルダがあり、新しい保存先がまだない場合は、インストール時にフォルダごと移動します。初回のみリポジトリの `ai-ime.local.json` をコピーします。以降はインストール先の設定を編集し、`launchctl kickstart -k "gui/$(id -u)/com.aiime.engine"` で反映します。

- `data/ai_ime.db` に確定履歴と候補の選択履歴、`data/training_log.jsonl` に学習用の確定例、`user_profile.json` に学習した語彙を保存します。これらのファイルは平文で、`logs/` にも変換時の入力や候補が残ることがあります。
- 変換や先読みでは、入力中の文字列、直前の文脈、アプリ名、学習済み語彙などが設定先の推論サーバーに送られることがあります。推論もこのMacだけで行う場合は、接続先をローカルに設定してください。
- 件数の確認には `"$HOME/Library/Application Support/MojiWeave/ime-engine" --stats` を使います。

---

## 構造化ログ確認 ＆ LoRA / DPO 学習用エクスポート

普段どおり使うだけで `data/ai_ime.db`（SQLite WAL）に確定履歴（`commits`）と AI 候補の却下ペア（`preferences`）がドメイン別に蓄積されます：

```powershell
# 蓄積件数・ドメイン別内訳・頻出語彙を確認（お試しLoRA目安: 500件 / 本番目安: 2,000件）
.\target\release\ime-engine.exe --stats

# 重複間引き済みの SFT 学習用 JSONL を出力（Unsloth QLoRA 対応）
.\target\release\ime-engine.exe --export-sft

# DPO 選好学習用 JSONL (prompt / chosen / rejected) を出力
.\target\release\ime-engine.exe --export-dpo
```

---

## Mac / Windows 間の学習データ同期（Tailscale サブ機ハブ構成）

外部クラウドを使わず、サブ機（GPU サーバー等）を同期ハブにして Mac と Windows の変換学習（`user_profile.json`）および LoRA / DPO 学習ログ（`commits` / `preferences`）を自動共有できます。

- **変換学習（双方向）**: 端末別カウント（CRDT）でマージするため、オフライン復帰後も競合や二重計上が起きません。打鍵・変換はローカルメモリ参照のまま 0ms で動作します。
- **学習ログ（端末 → サブ機集約）**: 各端末の SQLite から未送信分を冪等にサブ機の SQLite へ集約するため、サブ機上でそのまま `--export-sft` / `--export-dpo` して全端末分の LoRA を学習できます。
- **プライバシー保護**: `personal_snippets.json` に登録された値は同期前に自動除外され、ネットワークへ送信されません。

### 1. サブ機（ハブ）側で同期サーバーを起動
```powershell
# 例: ローカル 8082 番で起動し、Tailscale Serve 経由で HTTPS 公開
.\target\release\ime-engine.exe --sync-server --bind 127.0.0.1:8082 --token "YOUR_SECRET_TOKEN"
tailscale serve --bg --https=8082 http://127.0.0.1:8082
```

### 2. Mac / Windows 各端末の `ai-ime.local.json` に追記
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
※ `sync_url` を省略または `"off"` にすると同期は無効のまま動作します。環境変数（`AI_IME_SYNC_URL` / `AI_IME_SYNC_TOKEN` / `AI_IME_DEVICE_ID` / `AI_IME_SYNC_INTERVAL_SECS`）でも設定可能です。

---

## Mac / Windows リポジトリの自動最新化（Auto-Sync）

Mac・Windows 双方で開発を行う場合、`main` ブランチがクリーンな状態のときだけ 5 分ごとに `origin/main` を fast-forward 取得し、変更があった場合のみ自動で再ビルド・エンジン再起動を行うスクリプトを用意しています。作業ブランチ滞在中や未コミット変更がある間は自動でスキップされます。

- **Windows（タスクスケジューラ登録 / 解除）**:
  ```powershell
  powershell -ExecutionPolicy Bypass -File .\scripts\install-auto-sync.ps1
  # 解除: powershell -ExecutionPolicy Bypass -File .\scripts\uninstall-auto-sync.ps1
  ```
  - ログは `logs/auto-sync.log` に出力されます。`ime-engine.exe` はステージング先（`target/auto-sync-staging`）で事前ビルドしてから差し替えるため、再起動による停止は最小限です。
- **macOS（LaunchAgent 登録 / 解除）**:
  ```bash
  chmod +x ./macos/auto-sync.sh ./macos/install-auto-sync.sh ./macos/uninstall-auto-sync.sh
  ./macos/install-auto-sync.sh
  # 解除: ./macos/uninstall-auto-sync.sh
  ```
  - ログは `~/Library/Application Support/MojiWeave/logs/auto-sync.log` に出力されます。

---

## 不具合報告（GitHub Issues）

動作エラーや不具合を見つけた場合は、[GitHub Issues](https://github.com/Riku-Takata/mojiweave/issues) からご報告ください。

- **AI エージェント経由で報告する場合（推奨）**: リポジトリ直下の [AGENTS.md](AGENTS.md) に手順をまとめてあります。お使いのエージェントに「このエラーを `AGENTS.md` に従って Issue 報告して」と伝えるだけで、個人情報を自動除外した診断サマリー（`ime-engine --report`）付きで起票できます。
- **手動で報告する場合**: `ime-engine --report` の出力を Issue フォームに貼り付けてください（ホスト名・トークン・打鍵履歴は自動マスクされます）。

---

## ライセンス・謝辞

- 本プロジェクトのソースコードは [MIT License](LICENSE) の下で公開しています。
- `data/emoticon.tsv` および `data/emoji_data.tsv` は [google/mozc](https://github.com/google/mozc)（BSD-3-Clause License）のオープンソース辞書データを利用しています。
