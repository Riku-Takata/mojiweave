[MojiWeave](../README.md) / [ドキュメント](README.md)

# 開発とテスト

変更箇所を探すときは[コンポーネント一覧](architecture.md#コンポーネント一覧)から、変換の挙動を追うときは[変換の流れ](conversion.md)から始めてください。

## 作業ブランチ

リポジトリ直下で `git fetch origin` と `git status -sb` を実行します。未コミットの変更がない `main` で以下のように更新し、作業ブランチを作成します。

```bash
git pull --ff-only origin main
git switch -c fix/example
```

[自動更新](operations.md#自動更新)は作業ブランチや未コミットの変更がある状態ではスキップされます。変更は PR にまとめ、CI 通過後にマージします。エージェント向けの手順は [AGENTS.md](../AGENTS.md) にあります。

## ローカル検証

```bash
python -B scripts/test_build_lexicon.py
python -B scripts/test_compare_latency.py
cargo clippy --locked --workspace --all-targets -- -D clippy::correctness -D unused_must_use
cargo test --locked --workspace
cargo test --locked --workspace --release
```

macOS で `python` がない場合は `python3` を使います。通常のテストで実モデルを必要とするケースはスキップされます。

| 確認したいこと | コマンド |
| --- | --- |
| 入力中のエンジン再接続 | `cargo test --locked -p ime-engine portable_recovery` |
| オフライン候補の順位 | `cargo test --locked -p ime-engine offline_conversion_quality -- --nocapture` |
| 大量の学習データと再送 | `cargo test --locked -p ime-engine bulk_` |
| Windows の DLL 更新保留 | `.\scripts\test_update_tip.ps1` |
| macOS の更新ロック | `bash macos/Tests/install-lock.sh` |

## 回帰テストと CI

[変換品質の継続評価](quality.md)では、打鍵順の再現、既知の不一致の管理、実モデルによる確認手順を説明しています。

不具合を再現できる最小の入力例を作り、実際の個人情報やログは使わないでください。候補の順位は [conversion.tsv](../crates/ime-engine/testdata/conversion.tsv) に、打鍵順序や確定結果は [session/tests.rs](../crates/ime-engine/src/session/tests.rs) に追加します。

[Workspace tests](../.github/workflows/test.yml) は Windows、macOS、Linux でビルドとテストを実行します。リリース版の比較では、入力と Enter の応答時間を同じランナーで基準リビジョンと交互に計測します。保存完了までの待ち時間は別に集計します。比較条件と実行コマンドは[性能・品質テストの説明](../crates/ime-engine/testdata/README.md)を参照してください。
