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
| `←` / `→` | 複数文節のフォーカス移動（選択中文節に太い下線） |
| `Space` / `↓` / `↑` | 選択中文節の候補切り替え（8件以上は自動ページ送り） |
| `1` 〜 `7` / マウスクリック | 現在ページの候補を一発選択・確定 |
| `Enter` | 変換結果を確定（変換後そのまま次の文字を打ち始めても自動確定） |
| `Backspace` | かな1文字単位で削除 |
| `Shift + Space` | 未確定なし時：**全角スペース（`　`）** ／ 未確定あり時：変換せず半角スペース挿入 |
| `Ctrl + Backspace` | **直前の確定を取り消し（アンドゥ）** して未確定状態へ復元 |
| `Esc` | 変換キャンセル |

---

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

## ライセンス・謝辞

- 本プロジェクトのソースコードは [MIT License](LICENSE) の下で公開しています。
- `data/emoticon.tsv` および `data/emoji_data.tsv` は [google/mozc](https://github.com/google/mozc)（BSD-3-Clause License）のオープンソース辞書データを利用しています。
