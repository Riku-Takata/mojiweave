# MojiWeave

**日本語の文章に英単語を交ぜて打てる、macOS・Windows 向けの日本語入力システム（IME）です。**

ローマ字で入力すると、打ったところまでの変換結果がその場に表示されます。よく使う人名や専門用語は、選んで確定した表記を次の変換に生かします。辞書も AI モデルも自分の PC で動かせます。

[セットアップ](docs/setup.md) · [使い方](docs/usage.md) · [ドキュメント一覧](docs/README.md) · [不具合報告・機能要望](docs/issues.md)

## 入力してみる

| ローマ字入力 | 変換例 |
| --- | --- |
| `kyouhaiitenkidesu.` | 今日はいい天気です。 |
| `rustdeimewotsukuru` | RustでIMEを作る |
| `Gmailni` | Gmailに |
| `gomen` | 🙇 ／ m(_ _)m ／ 🙏 |

表示どおりでよければ **Enter** で確定します。別の候補を探すときは **Space**、文の一部だけ直すときは **← →** で文節を移動します。人名は変換前に **Tab** を押すと、姓と名を分けて選べます。

変換結果は辞書、モデル、学習履歴によって変わります。

## 使い始めるには

現在はソースからビルドして使います。[モデルの準備](docs/setup.md#モデルの準備)と[接続設定](docs/setup.md#接続設定)を済ませてから、使う OS の手順に進んでください。

- [macOS にインストール](docs/setup.md#macos) — 入力ソースに MojiWeave を追加します。
- [Windows にインストール](docs/setup.md#windows) — 日本語 IME として登録し、エンジンを起動します。

## 入力データの扱い

確定した文字や直前の文脈などが端末に保存されます。AI 変換や先読みでは設定した推論先に入力内容が送られます。1 台で使う場合は推論先をローカルに設定し、端末間同期を無効にしてください。

複数の PC で学習した語彙を共有したい場合は、[同期ハブ](docs/operations.md#同期ハブ)を利用できます。設定前に[保存・送信されるデータ](docs/data.md)をご確認ください。

## 開発とフィードバック

- [仕組みとコンポーネント](docs/architecture.md) · [開発とテスト](docs/development.md)
- [Issue の書き方とテンプレート](docs/issues.md) · [公開中の Issue](https://github.com/Riku-Takata/mojiweave/issues)

コードは [MIT License](LICENSE) で公開しています。辞書には[各データの利用条件](docs/dictionaries.md#辞書の出典と利用条件)が適用されます。
