[MojiWeave](../README.md) / [ドキュメント](README.md)

# 学習データとプライバシー

確定した表記は次の候補選びに使われます。モデルの追加学習は別途行う作業です。学習用のファイルやログには入力内容が含まれるため、公開・共有しないでください。

## 保存先と同期の方向

```mermaid
flowchart LR
    subgraph Device["Mac / Windows 各端末 (端末内)"]
        dev_db[("ローカル SQLite (data/ai_ime.db)")]
        dev_prof["user_profile.json (端末内参照)"]
    end

    subgraph SubHub["サブ機ハブ (ime-engine --sync-server)"]
        hub_commits[("集約 SQLite: commits / preferences (Mac + Win 全端末分)")]
        hub_prof[("集約 SQLite: remote_profile_entries (語彙 CRDT)")]
        export["--export-sft / --export-dpo (LoRA / DPO 学習データ出力)"]
    end

    dev_db -- "未送信ログを一方向で冪等集約" --> hub_commits
    dev_prof <-->|端末別カウントの双方向同期| hub_prof
    hub_commits --> export
```

確定した表記はメモリ内のプロファイルに反映され、専用のワーカーがプロファイル、学習ログ、SQLite の順に保存します。履歴・語彙・選好をまとめるトランザクションの対象は SQLite 内だけです。処理待ちが 128 件に達すると入力側が待つことがあります。エンジンを強制終了すると未保存のデータが失われることがあります。

[同期ハブ](operations.md#同期ハブ)を設定すると、履歴・選好を端末からハブに集約し、学習語彙は端末ごとの使用回数と削除情報を使って双方向に同期します。

## 記録するデータ

各端末とハブの SQLite（`data/ai_ime.db`）、端末のプロファイルや学習ログには次の情報が含まれます。

| 保存先 / テーブル | 用途 | 記録される主なフィールド |
|---|---|---|
| `commits` テーブル | **SFT（教師あり微調整）学習用** | `ts_epoch`, `session_id`, `domain`, `app_name`, `window_title`, `left_context`, `raw_romaji`, `kana`, `committed`, `commit_method`（`space_enter` / `digit` / `live_enter` / `auto_commit` 等） |
| `preferences` テーブル | **DPO（選好学習）用** | `ts_epoch`, `domain`, `app_name`, `left_context`, `raw_romaji`, `kana`, `chosen`（最終確定）, `rejected`（却下された AI 初回提案）, `reason` |
| `vocabulary` テーブル | 語彙の集計 | `raw_romaji`, `text`, `domain`, `count`, `last_ts` |
| `user_profile.json` | 候補の優先表示と端末間同期 | `raw`, `text`, `count`, `updated_epoch_secs`, `deleted_epoch_secs`, `device_counts`（端末別カウント） |
| `data/training_log.jsonl` | 追記型 JSONL ログ | `commits` と同等の確定イベント |

### 自動ドメイン分類（`classify_domain`）
アプリ名（`app_name`）とウィンドウタイトル（`window_title`）から、入力時の文体ドメインを自動で 5 分類して保存します。これにより、将来的に「論文用」「コード・技術記事用」「チャット用」などでデータを選別できます。

- `coding`: VS Code / Cursor / Terminal / PowerShell / GitHub / `.rs` `.py` `.ts` 等
- `research`: QGIS / ArcGIS / MATLAB / Word / Excel / Overleaf / LaTeX / arXiv / 論文・修論・衛星 等
- `note`: Note / Obsidian / Notion / Zenn / Qiita 等
- `chat`: Discord / Slack / LINE / Teams / X / Gmail 等
- `general`: 上記以外

## 推論とプライバシー

- **プライベートスニペットの除外処理 (`personal_snippets.json`)**:
  - `personal_snippets.json` に登録したメールアドレス・住所・所属・電話番号などの値は、**LLM リクエストの `left_context` / `app_name` / `window_title` からの自動除去、`commits` / `preferences` / `user_profile.json` への記録除外、および端末間同期からの除外** を行います。未登録の個人情報を自動で識別する機能ではありません。
- **推論サーバーへ送信される情報**:
  - Ollama への文節変換や先読みの要求には、入力中のローマ字やかな、直前の文脈（`left_context`）、アプリ名、ウィンドウタイトル（先頭 40 文字）、学習済み語彙（最大 40 件）が含まれる場合があります。zenz には読みと、取得できた場合は直前の文脈を送ります。
  - 推論を自分のマシン 1 台だけで完結させたい場合は、接続先を `http://127.0.0.1:...` に設定してください。
- **ローカル保存形式**:
  - `data/ai_ime.db`・`data/training_log.jsonl`・`user_profile.json`・`logs/` はローカルに平文で保存されます（いずれも `.gitignore` 対象）。

## 学習用データのエクスポート

```powershell
# 蓄積件数・ドメイン別内訳・頻出語彙を確認
.\target\release\ime-engine.exe --stats

# 重複間引き済みの SFT 学習用 JSONL を出力（Unsloth QLoRA 対応）
.\target\release\ime-engine.exe --export-sft

# DPO 選好学習用 JSONL (prompt / chosen / rejected) を出力
.\target\release\ime-engine.exe --export-dpo
```
※ macOS では `"$HOME/Library/Application Support/MojiWeave/ime-engine"` に置き換えて実行します。
