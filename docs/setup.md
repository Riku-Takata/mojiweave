[MojiWeave](../README.md) / [ドキュメント](README.md)

# セットアップ

ソースからビルドします。先に [macOS](#macos) または [Windows](#windows) の前提条件を確認し、推論先と設定ファイルを準備してから、使う OS の手順に進んでください。コマンドはリポジトリ直下で実行します。

```bash
git clone https://github.com/Riku-Takata/mojiweave.git
cd mojiweave
```

## モデルの準備

### Ollama モデルと必要 VRAM の目安

推論を行う PC に Ollama をインストールし、モデルを選んで取得します。VRAM の使用量はモデルや設定により変わります。

| 環境（VRAM 目安） | 推奨モデル | 備考 |
|---|---|---|
| **VRAM 12GB 以上** | `gemma4:12b` | 標準推奨。文脈付き分節変換・タイポ補正の精度が高い |
| **VRAM 8GB 前後** | `gemma4:e4b-it-qat` | `gemma4:12b` は VRAM 8GB 環境では全層が GPU に載らず失敗・低速化するため軽量モデルを推奨（応答が速く先読み／Space 変換に収まりやすい） |

```bash
ollama pull gemma4:12b
# VRAM 8GB 以下の場合は軽量モデルを使用:
# ollama pull gemma4:e4b-it-qat
```

### zenz 用 `llama-server` の起動（任意・高速ライブ変換）
zenz を使う場合は、[Miwa-Keita/zenz-v3.2-small-gguf](https://huggingface.co/Miwa-Keita/zenz-v3.2-small-gguf) から GGUF モデル（例: `ggml-model-Q5_K_M.gguf`）を入手し、`llama-server` で起動します。

`llama.cpp` で `unknown pre-tokenizer type: 'gpt2-small-japanese-char'` エラーになる場合は、`--override-kv` を指定して起動します。

```powershell
llama-server -m ggml-model-Q5_K_M.gguf --host 127.0.0.1 --port 8081 -c 2048 -np 2 -ngl 99 --override-kv tokenizer.ggml.pre=str:gpt-2
```

- 8081 番ポートが他のサービス（Windows の IIS 等）と競合する場合は任意の空きポートへ変更し、`ai-ime.local.json` の `zenz_url` も同じポートに合わせてください。

---

## 接続設定

[ai-ime.example.json](../ai-ime.example.json) をコピーして `ai-ime.local.json`（`.gitignore` 対象）を作成します。既存の設定は上書きせず、`llm_model` を取得したモデル名に合わせてください。

**1 台で使う場合**

この例では Ollama のみを使います。zenz も起動した場合は `zenz_url` を `http://127.0.0.1:8081/v1/completions` に変更します。
```json
{
  "llm_url": "http://127.0.0.1:11434/api/chat",
  "llm_model": "gemma4:12b",
  "zenz_url": "off",
  "timeout_ms": 8000
}
```

**別の PC で推論と同期を行う場合**

[同期ハブ](operations.md)を用意し、以下のホスト名とトークンを置き換えてください。端末ごとに異なる `device_id` を指定します。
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

## macOS

### 前提条件
- macOS 13+ / Xcode Command Line Tools（`swiftc`）
- Rust ツールチェーン（`rustup` / `cargo`）
- Python 3（初回辞書ビルド用）

> **推奨クローン先**: LaunchAgent 自動同期（`auto-sync`）を使う場合、macOS の TCC 保護を避けるため `~/Documents` 外（例: `~/mojiweave`）にクローンすることを推奨します。

### ビルド・インストール
```bash
# Rust エンジン + Swift InputMethodKit (.app) のビルド & LaunchAgent 登録
chmod +x ./macos/build-and-install.sh
./macos/build-and-install.sh
```

「システム設定 → キーボード → テキスト入力 → 入力ソース → 編集 → +」から **MojiWeave** を追加してください（候補に出ない場合は一度ログアウトして再ログインします）。

### macOS の配置先と設定反映
- 実行ファイル・設定・データ一式は `~/Library/Application Support/MojiWeave/` に配置されます（旧版 `Minamo` フォルダがある場合は初回インストール時に自動移行）。
- 初回のみリポジトリの `ai-ime.local.json` がコピーされます。以降はインストール先の設定を編集し、以下で反映します。
  ```bash
  launchctl kickstart -k "gui/$(id -u)/com.aiime.engine"
  ```

---

## Windows

### 前提条件
- Windows 10 / 11 (x64)
- Rust ツールチェーン（`rustup` / `cargo`）＋ Visual Studio Build Tools（C++ ワークロード）

### ビルド・TSF 登録・常駐起動
```powershell
# 1. ビルド
cargo build --release --locked

# 2. AppContainer（Windows 検索窓・WinUI3 等）からの読み込み権限付与 & COM/TSF 登録（管理者 PowerShell）
icacls ".\target\release" /grant "*S-1-15-2-1:(OI)(CI)(RX)" /grant "*S-1-15-2-2:(OI)(CI)(RX)"
regsvr32.exe "$PWD\target\release\ai_ime_tip.dll"
# ※ 解除: regsvr32.exe /u "$PWD\target\release\ai_ime_tip.dll"

# 3. 常駐エンジン起動（バックグラウンド・ウィンドウ非表示）
powershell -ExecutionPolicy Bypass -File .\scripts\start-engine.ps1

# 4. ログイン時自動起動の登録（解除は uninstall-startup.ps1）
powershell -ExecutionPolicy Bypass -File .\scripts\install-startup.ps1
```

Windows の入力切り替えで MojiWeave を選択します。人名や短い語のライブ変換も使う場合は [辞書を生成](dictionaries.md)してください。

## 動作確認

テキストエディタで MojiWeave を選び、`kana` と入力して未確定の文字が表示されることを確認します。Space で候補を開き、Enter で確定します。設定が反映されない場合は [診断コマンド](operations.md#cli) で推論先や辞書の状態を確認してください。
