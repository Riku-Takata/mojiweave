# AI-IME — ローカル完結・自分専用に育つ Windows ネイティブ AI-IME (Rust / TSF)

**CapsLock などのモード切り替えを廃止**し、ローマ字入力のままローカル LLM（Ollama / `llama-server`）で日本語・英語・カタカナ・顔文字・絵文字をシームレスに変換する Windows ネイティブ TSF IME です。

> **コンセプト：クラウドに全打鍵を送らず、自分のマシンだけで「自分専用のIME」を育てる**
> - すべての推論・辞書・確定ログは **自分のPC（＋自宅/サブ機 GPU サーバー）内で完全完結**。
> - 普段どおりタイピングするだけで、SQLite に **SFT / DPO（選好学習）データ** がアプリ・場面別（`coding` / `research` / `note` / `chat`）に自動蓄積され、将来的に自分専用の LoRA ファインチューニングモデルへ育てることができます。

---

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
[ ターゲットアプリ (メモ帳 / Chrome / VSCode / PowerToys / Windows検索 等) ]
   └─ ai_ime_tip.dll (TSF COM DLL / Rust)
         │  ・AppContainer対応 / リモートデスクトップ自動パススルー
         │  ・JISキーボード ToUnicode フル対応 / 選択文節の太い下線
         │  ・Named Pipe (\\.\pipe\ai-ime-engine)
         ▼
[ ime-engine.exe (ローカル常駐プロセス / Rust) ]
   ・0ms リアルタイムかな/英字プレビュー & かな1文字単位 Backspace
   ・先読み変換 (Speculative Prefetch) & ローカル LRU キャッシュ
   ・Win32 NOACTIVATE 候補ポップアップUI（ページ送り・クリック選択）
   ・SQLite 構造化ストレージ (commits / DPO preferences / vocabulary)
   ・ローカル専用プライベートスニペット (personal_snippets.json / 非送信)
         │  HTTP (Ollama / llama-server / OpenAI互換API)
         ▼
[ ローカルLLMサーバー (同一PC または LAN / Tailscale 経由のサブ機) ]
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
