# AI-IME — Modeless Windows TSF IME in Rust

CapsLock などのモード切り替えを廃止し、ローマ字入力のままローカル LLM（Ollama / `llama-server`）を活用して高精度に日本語・英語・カタカナ・顔文字・絵文字を変換する Windows ネイティブ TSF IME です。

## 主な機能

- **2プロセス分離アーキテクチャ**:
  - `ime-tip` (`ai_ime_tip.dll`): 極薄の Windows TSF COM DLL（AppContainer対応、リモートデスクトップ自動パススルー、JISキーボード `ToUnicode` フル対応、選択中文節の太い下線 `ITfDisplayAttributeProvider`）
  - `ime-engine` (`ime-engine.exe`): 常駐変換エンジン（Named Pipe IPC、0msリアルタイムかな/英字自動プレビュー、非同期ライブ漢字変換、文節単位変換・再変換、先読みキャッシュ）
- **ハイブリッド AI 変換**:
  - メイン LLM（Ollama `/api/chat` または OpenAI 互換 `/v1/chat/completions`）：周辺文脈（`left_context`）＋アクティブアプリ名＋ウィンドウタイトルを踏まえた高精度日英混在変換・ミスタイプ自動補正
  - 補助エンジン（任意）：`zenz-v3.2-small`（`llama-server`）による超低遅延かな漢字変換＆ライブ変換
  - **自動 VRAM 管理**：Ollama 利用時は 1打鍵目でバックグラウンド先読みロードし、無操作5分で自動解放
- **パーソナライズ＆LoRA学習データ基盤**:
  - 確定履歴・打ち直し修正からのゼロ手間自動学習（`user_profile.json`）
  - 構造化 SQLite データベース（`data/ai_ime.db`）による `commits` / `preferences`（DPO却下ペア）/ `vocabulary` のドメイン別記録と SFT / DPO JSONL エクスポート
  - ローカル完結プライベートスニペット（`personal_snippets.json`、ネットワーク送信なし）
- **顔文字・絵文字フル対応**:
  - Google Mozc 公式の顔文字 366種（`data/emoticon.tsv`）＆ 絵文字 1,925種（`data/emoji_data.tsv`）を内蔵、8件以上はページ送り＆マウスクリック選択に対応

## アーキテクチャ

```text
[ ターゲットアプリ (メモ帳 / Chrome / VSCode / PowerToys 等) ]
   └─ ai_ime_tip.dll (TSF COM DLL / Rust)
         │  Named Pipe (\\.\pipe\ai-ime-engine / AppContainer対応DACL)
         ▼
[ ime-engine.exe (ローカル常駐プロセス / Rust) ]
   ・0msリアルタイムかな/英字プレビュー & かな1文字単位Backspace
   ・先読み変換(Prefetch) & LRUキャッシュ & SQLite構造化ログ
   ・Win32 NOACTIVATE 候補ポップアップUI（ページ送り・クリック選択）
         │  HTTP (Ollama / llama-server / OpenAI互換API)
         ▼
[ ローカルLLMサーバー (同一PC または LAN / Tailscale 経由のサブ機) ]
```

## セットアップ

### 1. 設定ファイルの作成
`ai-ime.example.json` をコピーして `ai-ime.local.json`（`.gitignore` 対象）を作成し、接続先 LLM サーバーを指定します：

```json
{
  "llm_url": "http://127.0.0.1:11434/api/chat",
  "llm_model": "gemma4:12b",
  "zenz_url": "http://127.0.0.1:8081/v1/completions",
  "timeout_ms": 8000
}
```
※ 環境変数 `AI_IME_LLM_URL` / `AI_IME_LLM_MODEL` / `AI_IME_ZENZ_URL` でも上書き可能です。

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

### 4. エンジンの起動・自動起動設定
```powershell
# バックグラウンドでデタッチ起動
powershell -ExecutionPolicy Bypass -File .\scripts\start-engine.ps1

# Windows ログイン時の自動起動を登録
powershell -ExecutionPolicy Bypass -File .\scripts\install-startup.ps1
```

### 5. データ統計・LoRA 学習用エクスポート
```powershell
.\target\release\ime-engine.exe --stats
.\target\release\ime-engine.exe --export-sft
.\target\release\ime-engine.exe --export-dpo
```

## ライセンス・謝辞

- 本プロジェクトのソースコードは MIT License の下で公開しています。
- `data/emoticon.tsv` および `data/emoji_data.tsv` は [google/mozc](https://github.com/google/mozc)（BSD-3-Clause License）のオープンソース辞書データを利用しています。
