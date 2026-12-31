# MojiWeave — ローカル完結・自分の入力履歴から育つ macOS / Windows ネイティブ AI-IME

**MojiWeave** は、CapsLock などのモード切り替えを廃止し、ローマ字入力のままローカル LLM（Ollama / `llama-server`）で日本語・英語・カタカナ・顔文字・絵文字をシームレスに織り上げる、Rust + InputMethodKit (Swift) / TSF (COM DLL) 製のクロスプラットフォーム IME です。

最大の特徴は、**「普段どおりタイピングするだけで、自分の入力履歴・選好データが SFT / DPO 学習用データセットとして自動蓄積・集約され、将来的に自分専用の LoRA 変換モデルへ育てられる」** ことです。

> **コンセプト：クラウドに全打鍵を送らず、自分のマシンだけで「自分専用の IME」を育てる**
> - すべての推論・辞書・確定ログ・プライベートスニペットは **自分の PC（＋自宅/サブ機 GPU サーバー）内で完結**。
> - Mac と Windows の複数端末で使っても、**各端末のローカル SQLite → サブ機ハブの SQLite** へ学習ログが自動集約され、変換語彙は双方向同期（CRDT）されます。
> - 個人情報・秘密情報（`personal_snippets.json`）は、LLM 送信・学習ログ記録・端末間同期のすべてから自動除外されます。

---

## 目次
1. [全体アーキテクチャ](#全体アーキテクチャ)
2. [変換・補完の仕組み](#変換補完の仕組み)
3. [学習データの蓄積・収集内容・マルチデバイス集約（最大の特徴）](#学習データの蓄積収集内容マルチデバイス集約最大の特徴)
4. [何ができるか（変換イメージ）＆ キー操作](#何ができるか変換イメージ-キー操作)
5. [読みと人名変換・ローカル辞書](#読みと人名変換ローカル辞書)
6. [環境構築（セットアップ）](#環境構築セットアップ)
7. [マルチデバイス運用（Tailscale 同期ハブ & Auto-Sync）](#マルチデバイス運用tailscale-同期ハブ--auto-sync)
8. [CLI ユーティリティ一覧](#cli-ユーティリティ一覧)
9. [Issue 報告・要望の出し方](#issue-報告要望の出し方)
10. [リポジトリ構成・ライセンス](#リポジトリ構成ライセンス)

---

## 全体アーキテクチャ

1 台の PC でも動作しますが、標準・推奨構成は **Mac / Windows のクライアント端末 ＋ サブ機 GPU サーバー（Tailscale Serve 経由 HTTPS）** です。

```mermaid
flowchart LR
    subgraph Clients["クライアント端末 (macOS / Windows)"]
        mac["macOS: AiIme.app (InputMethodKit / Swift + カスタム NSPanel)"]
        win["Windows: ai_ime_tip.dll (TSF COM DLL / Rust)"]
    end

    subgraph Engine["各端末の常駐エンジン: ime-engine (Rust)"]
        core["0ms かな・英字プレビュー / 非同期ライブ変換 / 先読みキャッシュ"]
        local_data["ローカル辞書 (JMdict・JMnedict・絵文字) / プライベートスニペット"]
        local_db[("ローカル SQLite (バッファ) + user_profile.json")]
    end

    subgraph Hub["サブ機 GPU サーバー / ローカル (Tailscale HTTPS または localhost)"]
        ollama["Ollama (gemma4:12b, keep_alive: 5m, 先読みロード)"]
        zenz["llama-server (zenz-v3.2-small, ~40ms 高速変換)"]
        sync_srv["ime-engine --sync-server (同期ハブ)"]
        hub_db[("集約 SQLite (data/ai_ime.db: 全端末の学習データ蓄積)")]
    end

    mac -- "Unix Socket" --> core
    win -- "Named Pipe" --> core
    core --- local_data
    core --- local_db
    core -- "文脈付き分節変換 / 先読み" --> ollama
    core -- "高速かな漢字変換 / ライブ変換" --> zenz
    local_db <-- "語彙 CRDT 双方向同期 / ログ集約" --> sync_srv
    sync_srv --> hub_db
```

- **サブ機 GPU サーバー構成**:
  - メイン PC（Mac / Windows）は軽量なフロントエンド＋常駐エンジンのみで動作し、CPU / メモリ負荷が極めて低い。
  - サブ機の Ollama は `keep_alive: "5m"` で無操作時に **VRAM を自動解放** し、入力開始時に裏で自動プリロードするため、研究や画像処理などの GPU 作業と両立できます。
  - （任意）`zenz-v3.2-small`（VRAM 約 0.3 GB）を併用すると、約 40ms の超高速かな漢字変換とライブ変換が有効になります。
- **1 台構成（最小構成）**:
  - 同一 PC 上の `http://127.0.0.1:11434/api/chat`（Ollama）に接続するだけでそのまま動作します。

---

## 変換・補完の仕組み

MojiWeave は「打鍵時の 0ms レスポンス」と「文脈を踏まえた高精度 AI 変換」を両立するため、**入力中・変換時・確定後** の 3 段階で処理を行います。

### 1. 入力中（Space を押す前）
1. **0ms ローカル「かな／英字」自動プレビュー (`smart_live_preview`)**
   - 打鍵ごとにローカルで即座に日本語（ひらがな）か英語/コード入力かを判定し、モード切替なしでプレビュー表示します。
2. **非同期ライブ漢字変換 (`maybe_spawn_live_convert`)**
   - 英語入力を除外したうえで、助詞や句読点などの安全な文節境界（`は` `が` `を` `に` `で` `の` `と` `も` `へ` `。` `、` `です` `ます` `した`）に達したタイミングで、裏スレッドから `zenz-v3.2-small`（~40ms）を呼び出してライブ漢字変換します。
   - 未入力文字の先読み重複を防ぐ境界チェックと、不自然に短い出力を弾く切り詰めガードを備えています。
3. **投機的先読みキャッシュ (`schedule_speculative_prefetch`)**
   - `gemma4:12b` が VRAM に載っている状態で入力が **180ms 停止** すると、現在の文脈・アプリ名・学習語彙を添えて裏で分節変換を先読みし、`conversion_cache` に保存します。これにより `Space` を押した瞬間に **0ms キャッシュヒット** できます。

### 2. 変換時（`Space` / `Tab`）の優先順位
`Space` を押すと、以下の優先順位で候補を組み立てます（`Tab` は変換前の人名辞書分割専用）：

1. **プライベートスニペット (`personal_snippets.json`)**: 0ms ローカル一致。LLM へは一切送信しません。
2. **技術略語の保護**: `ime` → `IME`、`vram` → `VRAM`、`qgis` → `QGIS` など、小文字で打った技術略語を先頭に保護します。
3. **キャッシュ参照 または 並列 AI 推論**:
   - 先読みキャッシュがあれば 0ms で取得。
   - キャッシュミス時は、**`gemma4:12b`（文脈・アプリ名・学習済み語彙上位 40 件付き分節変換）** と **`zenz-v3.2-small`（かな漢字変換）** を並列実行します。
4. **ローカル辞書・学習語彙・記号の統合**:
   - 単文節では `user_profile.json` の完全一致学習語彙、ローカル辞書（JMdict / JMnedict / KANJIDIC2）の人名・同音異義語、Google Mozc 由来の顔文字（366 種）・絵文字（1,925 種）、ひらがな・カタカナ・生英字を候補リストに統合します。
   - 複数文節では `←` / `→` で文節を移動し、該当文節で再度 `Space` / `↓` を押すと、前後文脈と辞書読みヒント付きの文節別代替候補（`convert_clause_alternatives`）を取得します。

### 3. 確定・キャンセル時の自動学習
- **通常確定**: 確定した `raw_romaji -> committed` を `user_profile.json` と SQLite に自動記録します。
- **キャンセル後の分割修正学習**: 変換失敗時に `Esc` / `Backspace` でキャンセルし、直後に手動で分割して確定すると、元の読みと結合結果を自動学習します。
- **DPO 選好データの自動収集**: AI が最初に出した変換案（`initial_ai_proposal`）と異なる候補を選んで確定した場合、自動で `chosen`（採用）/ `rejected`（却下）ペアとして記録します。

---

## 学習データの蓄積・収集内容・マルチデバイス集約（最大の特徴）

MojiWeave は **「日常のタイピングそのものを、自分専用モデルのための高品質な学習データ収集パイプラインにする」** ことを目的に設計されています。

### 1. ローカル SQLite ＋ サブ機ハブ SQLite の 2 層構造

```mermaid
flowchart LR
    subgraph Device["Mac / Windows 各端末 (オフライン・0ms 動作)"]
        dev_db[("ローカル SQLite (data/ai_ime.db)")]
        dev_prof["user_profile.json (端末内 0ms 参照)"]
    end

    subgraph SubHub["サブ機ハブ (ime-engine --sync-server)"]
        hub_commits[("集約 SQLite: commits / preferences (Mac + Win 全端末分)")]
        hub_prof[("集約 SQLite: remote_profile_entries (語彙 CRDT)")]
        export["--export-sft / --export-dpo (LoRA / DPO 学習データ出力)"]
    end

    dev_db -- "未送信ログを一方向で冪等集約" --> hub_commits
    dev_prof <-- "端末別カウント (CRDT) で双方向同期" --> hub_prof
    hub_commits --> export
```

- **打鍵時は常にローカル完結（0ms）**: 確定時はまず端末側の `data/ai_ime.db` と `user_profile.json` に書き込みます。
- **バックグラウンド同期でサブ機 SQLite へ集約**: Tailscale 経由でサブ機の `ime-engine --sync-server` に定期同期され、**サブ機の SQLite 1 つに Mac と Windows 全端末分の学習ログが集約** されます。
- **LoRA / DPO 学習はサブ機だけで完結**: サブ機上で `--export-sft` / `--export-dpo` を実行するだけで、全端末分の学習用 JSONL を出力できます。

### 2. 収集されるデータの内容（完全透明化）

各端末およびサブ機ハブの SQLite（`data/ai_ime.db`）と関連ファイルには、以下のデータが保存されます。

| 保存先 / テーブル | 用途 | 記録される主なフィールド |
|---|---|---|
| `commits` テーブル | **SFT（教師あり微調整）学習用** | `ts_epoch`, `session_id`, `domain`, `app_name`, `window_title`, `left_context`, `raw_romaji`, `kana`, `committed`, `commit_method`（`space_enter` / `digit` / `live_enter` / `auto_commit` 等） |
| `preferences` テーブル | **DPO（選好学習）用** | `ts_epoch`, `domain`, `app_name`, `left_context`, `raw_romaji`, `kana`, `chosen`（最終確定）, `rejected`（却下された AI 初回提案）, `reason` |
| `vocabulary` テーブル / `user_profile.json` | **即時パーソナライズ（プロンプト注入・完全一致優先）** | `raw_romaji`, `text`, `count`, `updated_epoch_secs`, `device_counts`（CRDT 用端末別カウント） |
| `data/training_log.jsonl` | 追記型 JSONL バックアップログ | `commits` と同等の確定イベント |

#### 自動ドメイン分類（`classify_domain`）
アプリ名（`app_name`）とウィンドウタイトル（`window_title`）から、入力時の文体ドメインを自動で 5 分類して保存します。これにより、将来的に「論文用」「コード・技術記事用」「チャット用」などでデータを選別できます。

- `coding`: VS Code / Cursor / Terminal / PowerShell / GitHub / `.rs` `.py` `.ts` 等
- `research`: QGIS / ArcGIS / MATLAB / Word / Excel / Overleaf / LaTeX / arXiv / 論文・修論・衛星 等
- `note`: Note / Obsidian / Notion / Zenn / Qiita 等
- `chat`: Discord / Slack / LINE / Teams / X / Gmail 等
- `general`: 上記以外

### 3. プライバシー保護の境界（何が送られ、何が守られるか）

- **絶対に外部送信・学習されない情報 (`personal_snippets.json`)**:
  - `personal_snippets.json` に登録したメールアドレス・住所・所属・電話番号などの値は、**LLM リクエストの `left_context` / `app_name` / `window_title` からの自動除去、`commits` / `preferences` / `user_profile.json` への記録除外、および端末間同期からの除外** が徹底されます。
- **推論サーバーへ送信される情報**:
  - 変換や先読みの際、入力中のローマ字/かな、直前文脈（`left_context`）、アプリ名、ウィンドウタイトル（先頭 40 文字）、および `user_profile.json` の上位語彙（最大 40 件）が設定先の推論サーバーへ送られます。
  - 推論を自分のマシン 1 台だけで完結させたい場合は、接続先を `http://127.0.0.1:...` に設定してください。
- **ローカル保存形式**:
  - `data/ai_ime.db`・`data/training_log.jsonl`・`user_profile.json`・`logs/` はローカルに平文で保存されます（いずれも `.gitignore` 対象）。

### 4. LoRA / DPO 学習用データの確認とエクスポート

```powershell
# 蓄積件数・ドメイン別内訳・頻出語彙を確認（お試し LoRA 目安: 500 件 / 本番目安: 2,000 件）
.\target\release\ime-engine.exe --stats

# 重複間引き済みの SFT 学習用 JSONL を出力（Unsloth QLoRA 対応）
.\target\release\ime-engine.exe --export-sft

# DPO 選好学習用 JSONL (prompt / chosen / rejected) を出力
.\target\release\ime-engine.exe --export-dpo
```
※ macOS では `"$HOME/Library/Application Support/MojiWeave/ime-engine"` に置き換えて実行します。

---

## 何ができるか（変換イメージ）＆ キー操作

### 変換イメージ

| 入力（モード切替なし） | 動作・変換結果 | 特徴 |
|---|---|---|
| `kyouhaiitenkidesu.` *(Space なし)* | **`今日はいい天気です。`** | 非同期ライブ漢字変換（遅延 0ms プレビュー） |
| `rustdeimewotsukuru` + `Space` | **`Rustで\|IMEを\|作る`** | 日英混在＋文節自動分割（`←`/`→` で文節単位修正） |
| `deta-bunnseki` + `Space` | **`データ分析`** | 長音・タイポの自動補正 |
| `comit` + `Space` | **`commit`** | 英単語タイポ自動補正 |
| `ime` / `vram` / `qgis` | **`IME` / `VRAM` / `QGIS`** | 小文字で打った技術略語を崩さず自動保護 |
| `gomen` + `Space` | **`🙇` / `m(_ _)m` / `🙏`** | Google Mozc 由来の顔文字 366 種 ＋ 絵文字 1,925 種内蔵 |
| 変換失敗 → `Esc` → 手動分割確定 | **次回から自動で 1 位に表示** | ショートカット不要の自動学習 |

### キー操作チートシート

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

漢字の音読み・訓読みからも候補を追加します。文節変換では辞書の候補を21件で打ち切らず、重複を除いてページ送りで表示します。

### 人名変換（`Tab`）

確定履歴の最上位が辞書にある人名または姓と名の組み合わせに一致すると、読みを打ち終えた時点でその表記を表示します。
- `Space` の通常変換でも著名人等のフルネームや一般語の同音異義語を補完します。
- 姓名を組み合わせて変換したいときは読みを入力し、変換前に `Tab` を押します。`↑`/`↓` で姓を選び、`→` で名へ移り、`↑`/`↓` で選んで `Enter` で確定します（数字キーやクリックでは選択後に次の文節へ進み、最後の文節で確定）。
- 姓名分割は合計 4〜16 文字・各 2 文字以上で姓の最長一致を採用します。なお `Tab` は秘密入力モードではありません。

### 文中の人名と母音の重複

文中の読みと確定履歴が一致し、辞書が名前の表記を裏付ける場合は、変換結果に含まれる同じ読みの人名を学習済みの表記に戻します。姓と名の間に文節の区切りがある場合も照合します。

連続した母音を1つ減らした読みが辞書の語や助動詞に一致する場合、元の読みも辞書で確認して補正を判断します。単文節の候補には元のかなも残ります。補正に使う助動詞・助詞の索引は辞書の再生成で追加できます。

### 辞書の導入と更新（JMdict / JMnedict / KANJIDIC2）
- **macOS**: `./macos/build-and-install.sh` が初回に Python 3 で辞書を取得し、端末内で `data/lexicon.tsv` を生成します。自動取得を省く場合は `MOJIWEAVE_DOWNLOAD_LEXICON=0` を指定します（辞書なしでも通常変換は動作します）。更新時は `python3 scripts/build_lexicon.py` 後に再インストールします。
- **Windows**: リポジトリ直下で `python scripts/build_lexicon.py` を実行後、エンジンを再起動します。
- 取得済みの `JMdict_e.gz` と `JMnedict.xml.gz` がある場合は `--source-dir` で指定できます。同じ場所に `kanjidic2.xml.gz` があれば音読み・訓読みも取り込みます。

**短い語のライブ変換**では、読みが一致した単語や複合語、助詞でつながる短文を端末内で照合します。入力した範囲だけを表示し、Space で別候補を選べます。未入力の語尾は予測しません。`AI_IME_LIVE_CONVERT=0` で無効にできます。

macOS のインストーラーは初回に `data/preview.tsv` も生成します。Windows では辞書生成後に `python scripts/build_preview.py` を実行します。更新には同じスクリプトを実行して再インストールまたは再起動してください。生成時に [Mozc の辞書](https://github.com/google/mozc/tree/83e3c2bc7dd937cdfaeefc12dffce68a1e4a58bb/src/data/dictionary_oss) のコストと [Vim 日本語ヘルプ](https://github.com/vim-jp/vimdoc-ja/tree/ce6b8e31b06ece5d372e54829a70fd53500af6a0/doc) の複合語出現回数を使います。これらの取得は生成時のみで、ローカルに保存したファイルは `--source-dir` で指定できます。索引は Git 管理外です。生成できなかった場合も従来の変換は利用できます。

> `data/lexicon.tsv` は [JMdict](https://www.edrdg.org/jmdict/j_jmdict.html) 、[JMnedict](https://www.edrdg.org/enamdict/enamdict_doc.html)、[KANJIDIC2](https://www.edrdg.org/kanjidic/kanjidic2.html) からの派生データ（Git 管理外）です。原辞書の著作権は Electronic Dictionary Research and Development Group に帰属し、[EDRDG の利用条件](https://www.edrdg.org/edrdg/licence.html) と [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/) が適用されます。

---

## 環境構築（セットアップ）

### 0. 推論バックエンドの準備（Ollama / zenz）

#### Ollama モデルと必要 VRAM の目安
| 環境（VRAM 目安） | 推奨モデル | 備考 |
|---|---|---|
| **VRAM 12GB 以上** | `gemma4:12b` | 標準推奨。文脈付き分節変換・タイポ補正の精度が高い |
| **VRAM 8GB 前後** | `gemma4:e4b-it-qat` | `gemma4:12b` は VRAM 8GB 環境では全層が GPU に載らず失敗・低速化するため軽量モデルを推奨（応答が速く先読み／Space 変換に収まりやすい） |

```bash
ollama pull gemma4:12b
# VRAM 8GB 以下の場合は軽量モデルを使用:
# ollama pull gemma4:e4b-it-qat
```

#### zenz 用 `llama-server` の起動（任意・高速ライブ変換）
約 40ms の高速かな漢字変換・ライブ変換を有効にするには、[Miwa-Keita/zenz-v3.2-small-gguf](https://huggingface.co/Miwa-Keita/zenz-v3.2-small-gguf) から GGUF モデル（例: `ggml-model-Q5_K_M.gguf`）を入手し、`llama-server` で起動します。

本家の `llama.cpp` でそのまま読み込むと `unknown pre-tokenizer type: 'gpt2-small-japanese-char'` エラーになるため、`--override-kv` を指定して起動します：

```powershell
llama-server -m ggml-model-Q5_K_M.gguf --host 127.0.0.1 --port 8081 -c 2048 -np 2 -ngl 99 --override-kv tokenizer.ggml.pre=str:gpt-2
```

- 8081 番ポートが他のサービス（Windows の IIS 等）と競合する場合は任意の空きポートへ変更し、`ai-ime.local.json` の `zenz_url` も同じポートに合わせてください。

---

### 1. 設定ファイルの作成（`ai-ime.local.json`）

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

> **推奨クローン先**: LaunchAgent 自動同期（`auto-sync`）を使う場合、macOS の TCC 保護を避けるため `~/Documents` 外（例: `~/mojiweave`）にクローンすることを推奨します。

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

### 4. プライベートスニペットの設定（任意）

初回起動時に生成される `personal_snippets.json`（`.gitignore` 対象）に読みと展開先を記入します（保存するだけで自動リロード）：

```json
{
  "snippets": {
    "めーる": ["you@example.com"],
    "しょぞく": ["〇〇大学 〇〇研究室"]
  }
}
```

---

## マルチデバイス運用（Tailscale 同期ハブ & Auto-Sync）

### 1. サブ機（ハブ）側で同期サーバーを起動 & Tailscale Serve で公開
```powershell
# ローカル 8082 番で SQLite 集約ハブを起動
.\target\release\ime-engine.exe --sync-server --bind 127.0.0.1:8082 --token "YOUR_SECRET_TOKEN"

# Tailscale Serve 経由で Ollama (11434) / zenz (8081) / 同期ハブ (8082) を HTTPS 公開
tailscale serve --bg --https=11434 http://127.0.0.1:11434
tailscale serve --bg --https=8081  http://127.0.0.1:8081
tailscale serve --bg --https=8082  http://127.0.0.1:8082
```
各端末の `ai-ime.local.json` に `llm_url`・`zenz_url`・`sync_url`・`sync_token`・`device_id` を設定すると、サブ機の推論とバックグラウンド自動同期が有効になります。

### 2. リポジトリ自動最新化（Auto-Sync）
Mac・Windows 双方で開発・利用する場合、`main` ブランチがクリーンな状態のときだけ 5 分ごとに `origin/main` を fast-forward 取得し、変更があった場合のみ自動で再ビルド・エンジン再起動を行うスクリプトを用意しています（作業ブランチ滞在中や未コミット変更がある間は自動スキップ）。

未確定の入力があるときは、更新のビルド後に入れ替えを延期します。自動更新は保留を記録し、次回の同期で新しいコミットがなくても再試行します。ロックファイルと保留ファイルに入力本文は保存しません。

- macOS では初回の移行時に旧版が選択されている場合、別の入力ソースに切り替わるまで適用を待ちます。新版では入力欄ごとに共有ロックを持ち、確定・取消後に解放します。エンジンの異常終了時は Mac の入力メソッドがメモリ内に保持した読み・表示・文節・候補を次の打鍵で復元します。入力メソッド自身の終了や Mac の再起動をまたいだ復元はできません。
- Windows では新版エンジンと自動更新スクリプトの両方が導入された後、入力中のパイプがある間はエンジンの入れ替えを延期します。Windows の入力クライアントも、エンジンが再起動したときはメモリ内の未確定文と候補を復元します。フォーカス移動時は元の入力欄に表示された文字を残し、新しい入力欄に引き継ぎません。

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

## CLI ユーティリティ一覧

| コマンド | 用途 |
|---|---|
| `ime-engine --stats` | SQLite の蓄積件数・ドメイン別内訳・頻出語彙を確認 |
| `ime-engine --export-sft [path]` | 重複間引き済みの SFT 学習用 JSONL を出力（Unsloth QLoRA 対応） |
| `ime-engine --export-dpo [path]` | DPO 選好学習用 JSONL（`prompt` / `chosen` / `rejected`）を出力 |
| `ime-engine --report` | 個人情報・ホスト名・トークンをマスクした環境診断サマリーを出力（Issue 報告用） |
| `ime-engine --sync-server [--bind ADDR] [--token TOKEN]` | Tailscale ハブ用の学習データ集約・同期サーバーを起動 |

---

## Issue 報告・要望の出し方

動作エラー・変換不具合・機能要望などは、[GitHub Issues](https://github.com/Riku-Takata/mojiweave/issues) から起票してください。

### 1. AI エージェント経由で起票する（推奨）
リポジトリ直下の [AGENTS.md](AGENTS.md) に、重複チェック・プライバシー保護ルール・診断情報の収集手順をまとめています。  
お使いの AI エージェント（Antigravity / Codex / Claude Code 等）に **「この不具合を `AGENTS.md` に従って Issue 報告して」** と伝えるだけで、マスク済みの診断出力（`ime-engine --report`）と推定原因付きの安全な Issue を起票できます。

### 2. 手動で起票する
1. **重複チェック**: 先に [Open Issues](https://github.com/Riku-Takata/mojiweave/issues?q=is%3Aissue+is%3Aopen) を確認し、同じ事象の Issue が既にあれば新規作成せずコメントで再現情報・環境を追記してください。
2. **プライバシー保護済み診断の取得**: 以下のコマンドを実行し、出力をコピーします（ホスト名・トークン・打鍵履歴は自動でマスクされます）。
   ```powershell
   # Windows
   .\target\release\ime-engine.exe --report
   ```
   ```bash
   # macOS
   "$HOME/Library/Application Support/MojiWeave/ime-engine" --report
   ```
3. **Issue フォームから投稿**: [New Issue](https://github.com/Riku-Takata/mojiweave/issues/new/choose) の **Bug Report / 不具合報告** テンプレートを開き、以下を記入して送信します。
   - 現象と再現手順（利用アプリ名・OS・期待動作 vs 実際の動作）
   - `ime-engine --report` の出力

### 3. Issue に含めてはいけない情報（プライバシー注意）
公開リポジトリのため、以下は **絶対に貼り付けない** でください。
- `ai-ime.local.json`、`personal_snippets.json`、`user_profile.json`、`data/ai_ime.db` の内容
- 生の `logs/ime-engine.log`（打鍵したローマ字や確定文が含まれます）
- Tailscale ホスト名（`*.ts.net`）、プライベート IP、API キー、`sync_token`
- 本名・メールアドレス・画面上の個人情報や機密テキスト

### 4. 修正反映のながれ
- 修正 PR が `main` にマージされると、Auto-Sync を有効にしている端末は自動で最新化されます。
- Windows の Auto-Sync は、既存の `target\release\ai_ime_tip.dll` を同じパスで更新します。使用中で差し替えられない場合は次回の同期まで待ちます。古い DLL を読み込んでいるアプリは再起動後に新版を使用します。初回登録や登録先の変更には管理者権限での TSF 登録が必要です。

---

## リポジトリ構成・ライセンス

### ディレクトリ構成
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

### ライセンス・謝辞
- 本プロジェクトのソースコードは [MIT License](LICENSE) の下で公開しています。
- `data/emoticon.tsv` および `data/emoji_data.tsv` は [google/mozc](https://github.com/google/mozc)（BSD-3-Clause License）のオープンソース辞書データを利用しています。
- ローカル辞書（`data/lexicon.tsv`）の生成元データには [EDRDG](https://www.edrdg.org/) の JMdict / JMnedict / KANJIDIC2（CC BY-SA 4.0）を利用しています。
