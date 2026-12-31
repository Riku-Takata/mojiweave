[MojiWeave](../README.md)

# ドキュメント

## 使い始める

| やりたいこと | 読むページ |
| --- | --- |
| 初めて使う | [モデルと接続先の準備](setup.md) → [macOS](setup.md#macos) ／ [Windows](setup.md#windows) → [動作確認](setup.md#動作確認) |
| 入力のしかたを調べる | [キー操作](usage.md#キー操作)・[人名変換やスニペット](usage.md) |
| 人名や短い語の候補を増やす | [辞書の導入・更新・利用条件](dictionaries.md) |

## データと運用

- [学習データとプライバシー](data.md) — 保存項目、推論先に送る内容、学習用データの出力
- [端末間同期と自動更新](operations.md) — 同期ハブ、更新の保留と再試行、[CLI 一覧](operations.md#cli)

## 不具合報告と開発

- [Issue の出し方](issues.md) — 匿名化診断、[不具合のテンプレート](issues.md#不具合報告)、[機能要望のテンプレート](issues.md#機能要望)
- [アーキテクチャ](architecture.md) — 全体図、各コンポーネントの責務、実装ファイル
- [変換の流れ](conversion.md) — 入力中の表示、文節と候補、確定と学習
- [変換品質の継続評価](quality.md) — 打鍵テスト、実モデル検証、検出結果の読み方
- [開発とテスト](development.md) — ローカル検証、性能比較、CI、PR の手順
