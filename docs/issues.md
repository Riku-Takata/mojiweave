[MojiWeave](../README.md) / [ドキュメント](README.md)

# Issue の出し方

1. [公開中の Issue](https://github.com/Riku-Takata/mojiweave/issues?q=is%3Aissue+is%3Aopen) を検索します。同じ症状や要望があれば、追加情報をその Issue にコメントしてください。
2. 不具合の場合は、公開してよい架空の入力例で再現手順を作り、下の手順で診断情報を取得します。
3. [不具合報告](https://github.com/Riku-Takata/mojiweave/issues/new?template=bug_report.yml) または [機能要望](https://github.com/Riku-Takata/mojiweave/issues/new?template=feature_request.yml) を開き、内容を確認して投稿します。

## 公開前の確認

Issue・コメント・添付画像は公開されます。次の情報は載せないでください。

- 実際の打鍵履歴、確定文、本名、メールアドレス、画面に映った個人情報や機密情報
- `ai-ime.local.json`、`personal_snippets.json`、`user_profile.json`、`data/ai_ime.db` の中身
- `logs/ime-engine.log` などの生ログ、学習用 JSONL、エクスポートしたデータ
- Tailscale ホスト名、プライベート IP、API キー、`sync_token`

## 匿名化診断

**Windows** ではリポジトリ直下の PowerShell で実行します。

```powershell
.\target\release\ime-engine.exe --report
```

**macOS** ではインストール済みのエンジンを使います。

```bash
"$HOME/Library/Application Support/MojiWeave/ime-engine" --report
```

出力を読み、上記の情報が含まれていないことを確認してください。診断を取得できない場合はその旨と OS・バージョンを書いてください。

## コピー用テンプレート

フォームを使わずに本文を書くときや、既存の Issue に再現情報を追記するときに使えます。

### 不具合報告

タイトル例　「長文中の英字の直後で日本語のライブ変換が止まる」

```markdown
## 現象
どの場面で何が起きましたか？

## 再現手順
1. OS・アプリ・入力モードを記載
2. 架空の入力例と押したキーを順に記載
3. 症状が起きるタイミングと頻度を記載

## 期待した結果

## 実際の結果

## 関係しそうな実装（分かる場合）

## 診断情報
公開前に確認した ime-engine --report の出力
```

### 機能要望

```markdown
## 利用場面と困りごと

## 希望する動作

## 入力例と期待する結果

## 現在の回避策（あれば）
```

## AI エージェントに依頼するとき

「この不具合を AGENTS.md に従って Issue 報告して」と伝えます。[AGENTS.md](../AGENTS.md) に沿って、匿名化診断、重複確認、関連コードの調査を行い、**投稿前にタイトルと本文を本人が確認**します。

## 修正を取り込む

修正 PR が `main` にマージされた後、[自動更新](operations.md#自動更新)を使うか、[セットアップ](setup.md)の手順で再ビルドします。
