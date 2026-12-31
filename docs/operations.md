[MojiWeave](../README.md) / [ドキュメント](README.md)

# 端末間同期と自動更新

学習データの共有と、ソースコードの自動更新は独立した機能です。どちらも任意です。同期を有効にする前に [保存・送信するデータ](data.md) を確認してください。

## 同期ハブ

推論も別の PC に任せる場合の例です。推論用のポートは利用するものだけを設定し、同期ハブと各端末に同じトークンを設定します。

```powershell
# ローカル 8082 番で SQLite 集約ハブを起動
.\target\release\ime-engine.exe --sync-server --bind 127.0.0.1:8082 --token "YOUR_SECRET_TOKEN"

# Tailscale Serve 経由で Ollama (11434) / zenz (8081) / 同期ハブ (8082) を HTTPS 公開
tailscale serve --bg --https=11434 http://127.0.0.1:11434
tailscale serve --bg --https=8081  http://127.0.0.1:8081
tailscale serve --bg --https=8082  http://127.0.0.1:8082
```
各端末の [接続設定](setup.md#接続設定) に `llm_url`・`zenz_url`・`sync_url`・`sync_token`・`device_id` を設定すると、サブ機の推論とバックグラウンド自動同期が有効になります。

## 自動更新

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

- Windows の Auto-Sync は、既存の `target\release\ai_ime_tip.dll` を同じパスで更新します。使用中で差し替えられない場合は次回の同期まで待ちます。古い DLL を読み込んでいるアプリは再起動後に新版を使用します。初回登録や登録先の変更には管理者権限での TSF 登録が必要です。

## CLI

Windows では `.\target\release\ime-engine.exe`、macOS では `"$HOME/Library/Application Support/MojiWeave/ime-engine"` を使います。

| コマンド | 用途 |
|---|---|
| `ime-engine --stats` | SQLite の蓄積件数・ドメイン別内訳・頻出語彙を確認 |
| `ime-engine --export-sft [path]` | 重複間引き済みの SFT 学習用 JSONL を出力（Unsloth QLoRA 対応） |
| `ime-engine --export-dpo [path]` | DPO 選好学習用 JSONL（`prompt` / `chosen` / `rejected`）を出力 |
| `ime-engine --report` | 個人情報・ホスト名・トークンをマスクした環境診断サマリーを出力（Issue 報告用） |
| `ime-engine --sync-server [--bind ADDR] [--token TOKEN]` | Tailscale ハブ用の学習データ集約・同期サーバーを起動 |
