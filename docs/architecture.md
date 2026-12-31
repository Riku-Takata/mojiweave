[MojiWeave](../README.md) / [ドキュメント](README.md)

# アーキテクチャとコンポーネント

## 入力から確定まで

macOS と Windows は入力欄とのやり取りをそれぞれの OS に合わせて実装し、同じ Rust エンジンで変換します。推論先は端末内または別の PC に配置できます。同期ハブは任意です。

```mermaid
flowchart LR
    subgraph Clients["クライアント端末 (macOS / Windows)"]
        mac["macOS: AiIme.app (InputMethodKit / Swift + カスタム NSPanel)"]
        win["Windows: ai_ime_tip.dll (TSF COM DLL / Rust)"]
    end

    subgraph Engine["各端末の常駐エンジン: ime-engine (Rust)"]
        core["かな・英字プレビュー / 非同期ライブ変換 / 先読みキャッシュ"]
        local_data["ローカル辞書 (JMdict・JMnedict・絵文字) / プライベートスニペット"]
        local_db[("ローカル SQLite (バッファ) + user_profile.json")]
    end

    subgraph Hub["サブ機 GPU サーバー / ローカル (Tailscale HTTPS または localhost)"]
        ollama["Ollama (gemma4:12b, keep_alive: 5m, 先読みロード)"]
        zenz["llama-server (zenz-v3.2-small, ライブ変換)"]
        sync_srv["ime-engine --sync-server (同期ハブ)"]
        hub_db[("集約 SQLite (data/ai_ime.db: 全端末の学習データ蓄積)")]
    end

    mac -- "Unix Socket" --> core
    win -- "Named Pipe" --> core
    core --- local_data
    core --- local_db
    core -- "文脈付き分節変換 / 先読み" --> ollama
    core -- "高速かな漢字変換 / ライブ変換" --> zenz
    local_db <-->|語彙の双方向同期・ログ集約| sync_srv
    sync_srv --> hub_db
```

## コンポーネント一覧

| 処理 | 主な実装 | 役割 |
| --- | --- | --- |
| Windows の入力 | [text_service](../crates/ime-tip/src/text_service/mod.rs)・[edit_session](../crates/ime-tip/src/edit_session.rs) | TSF からキーを受け取り、未確定文字と確定結果をアプリに反映 |
| macOS の入力 | [AiImeInputController](../macos/Sources/AiImeInputController.swift)・[CandidatePanel](../macos/Sources/CandidatePanel.swift) | InputMethodKit で入力欄の未確定範囲と候補パネルを管理 |
| 通信 | [protocol](../crates/protocol/src/lib.rs)・[pipe_server](../crates/ime-engine/src/pipe_server.rs) | 1 行に 1 件の JSON で打鍵、候補、確定、取消などを伝達 |
| 変換制御 | [session](../crates/ime-engine/src/session/mod.rs)・[state](../crates/ime-engine/src/session/state.rs) | セッション別の読み、文節、選択中の候補、変換要求を管理 |
| 辞書と補正 | [lexicon](../crates/ime-engine/src/lexicon.rs)・[correction](../crates/ime-engine/src/correction.rs)・[romaji](../crates/ime-engine/src/romaji.rs) | 読みの照合、人名の復元、母音の重複補正、かなと英字の判定 |
| AI 変換 | [llm](../crates/ime-engine/src/llm.rs)・[live](../crates/ime-engine/src/session/live.rs)・[convert](../crates/ime-engine/src/session/convert.rs) | 推論先への接続、入力中の表示、文節別の候補生成 |
| 個人設定と学習 | [snippets](../crates/ime-engine/src/snippets.rs)・[profile](../crates/ime-engine/src/profile/mod.rs) | 登録した定型文の展開、確定語彙の優先表示と削除 |
| 保存と同期 | [storage](../crates/ime-engine/src/storage/mod.rs)・[sync](../crates/ime-engine/src/sync.rs)・[sync_store](../crates/ime-engine/src/storage/sync_store.rs) | SQLite への記録、ハブとの通信、差分取得と重複の除外 |

変換処理の詳細は[変換の流れ](conversion.md)、各テーブルの保存項目は[学習データとプライバシー](data.md)を参照してください。

## 再接続と更新

[Windows クライアント](../crates/protocol/src/recovery.rs)と [macOS クライアント](../macos/Sources/UnixSocketClient.swift) は未確定の入力状態をメモリに保持します。エンジンの再起動後、[復元処理](../crates/ime-engine/src/session/recovery.rs) がセッション ID と文節・候補の範囲などを検査します。入力クライアント自体が終了すると、この情報も失われます。

更新時は Windows のパイプ処理と macOS の [CompositionLock](../macos/Sources/CompositionLock.swift) が、未確定入力のある間に入れ替えが始まらないよう制御します。[自動更新の設定](operations.md#自動更新)も参照してください。

## リポジトリ構成

```text
.
├── crates/
│   ├── ime-engine/     # クロスプラットフォーム Rust エンジン (ローマ字・辞書・LLM/Zenz・SQLite・同期ハブ)
│   ├── protocol/       # IPC プロトコル (Windows Named Pipe / macOS Unix Socket, NDJSON)
│   └── ime-tip/        # Windows TSF COM DLL フロントエンド (Rust)
├── macos/              # macOS InputMethodKit フロントエンド (Swift / カスタム NSPanel) & Auto-Sync
├── docs/               # 利用・開発・運用ガイド
├── scripts/            # Windows 登録・常駐・Auto-Sync スクリプト & 辞書生成 (build_lexicon.py)
├── data/               # 顔文字・絵文字 TSV（lexicon.tsv / ai_ime.db はローカル生成・Git 管理外）
├── AGENTS.md           # AI エージェント向け開発・同期・Issue 報告プロトコル
└── ai-ime.example.json # 設定テンプレート
```
