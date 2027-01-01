[MojiWeave](../README.md) / [ドキュメント](README.md)

# 変換品質の継続評価

[既存の候補順位テスト](../crates/ime-engine/testdata/README.md)に加えて、実際のキー入力を Rust のエンジンに順番に渡します。入力例はすべて架空のもので、辞書・プロファイル・データベースはテスト用です。実際のユーザーの入力履歴をテストデータに含めないでください。

## PR ごとの検証

リポジトリ直下で実行します。Python の外部パッケージや実モデルは不要です。

```sh
python -B scripts/test_evaluate_quality.py
python -B scripts/evaluate_quality.py
```

[Workspace tests](../.github/workflows/test.yml) の Linux リリースジョブが PR と main 更新ごとに同じ検証を行います。実行概要には分類別の集計と例、`ime-quality` 成果物には全件の `offline.json` と概要の `offline.md` が残ります。ローカル出力先は `target/quality/` です。Rust 側の観測テストは通常の `cargo test` ではスキップされ、上のスクリプトが個別に起動して判定します。

### 何を比較するか

| 分類 | 初回件数 | 判定 |
| --- | ---: | --- |
| uppercase / acronym / mixed / slang | 570 | 38 語 × 3 位置 × 5 種の後続文字列。期待する英字表記を含むか。周囲の日本語の意味は評価しない |
| length | 240 | 20 通りの長さ × 12 種の挿入文字列。72 かなの境界前後を含む全文一致 |
| preview | 11 | 入力直後の表示。複数の許容表記を指定可能 |
| literal | 20 | 数値・日付・ファイル名・メール等を Enter で直接確定した結果 |
| backspace / retype | 14 | 1 回削除した表示、または削除後に `ma` を追加入力して確定した結果 |
| shift_space | 2 | Shift＋Space 後に `x` を追加して確定。日本語を維持するという暫定の期待値と英字の対照例 |
| escape / cancel_commit | 4 | 固定の先読み候補を注入し、Space → Esc と、その後の Enter が変換前の表示に戻るか |

## 不一致を管理する手順

[評価ケース](../crates/ime-engine/testdata/quality.tsv)はタブ区切りで、分類・入力・期待表記の順です。許容する表記を `|` で区切ります。組み合わせ生成とキー操作の追加先は [quality.rs](../crates/ime-engine/src/session/tests/quality.rs) です。

1. 期待値を先に決め、評価を実行します。実際の結果は JSON の `actual` で確認します。新規の不一致は `new`、既知の不一致と異なる結果は `changed` で、どちらも CI が失敗します。
2. [既知の不一致](../crates/ime-engine/testdata/quality-known.tsv)には初回の未修正分を記録しています。分類・入力・期待値・実測値がすべて一致した場合だけ `known` になります。総件数が同じでも別の入力が失敗すれば検知します。
3. 修正後に `resolved` が出たら、その行だけを既知の不一致から削除し、期待値とテストは残します。削除し忘れると通常の CI は失敗します。修正後の再発は `new` になります。実測値で一括上書きしないでください。
4. `python -B scripts/evaluate_quality.py --strict` は未解決の不一致が1件でもあると失敗します。件数の下限、入力 ID の重複、既知ケースの欠落も検査します。

## 実モデルで確認する

```sh
python -B scripts/evaluate_quality.py --models
```

Ollama の `gemma4:12b`（ローカル 11434 番）と zenz（ローカル 8081 番）を用意します。[モデルの準備](setup.md#モデルの準備)を参照してください。推論先はテスト内でループバックに固定し、通常の PR では実行しません。

- 18 例を約 90 ミリ秒間隔で入力します。最後の打鍵後の表示（live）と、さらに 500 ミリ秒待ってからの Space 変換（space）を別々に判定します。`models.json` の `trace` には打鍵ごとの表示も残ります。入力ごとにセッションを分け、同一実行ではキャッシュを共有します。
- 文脈比較（context）は「で文字」と「絵文字」の違いを調べるため、3 条件で文節変換を直接呼びます。文脈がない場合も元の文で意図した表記との差を記録します。
- 推論結果や途中表示には揺れがあります。参考表記との不一致は要確認として報告し、`--models --strict` のときに失敗とします。接続確認やテスト実行の失敗は常にエラーです。実行結果は `target/quality/models.json` と `models.md` に出力します。

## 初回の検出結果

基準は `58b5b1e`。オフライン 861 件中 172 件に差がありました。内訳は英字保持・正規化 148 件、数値などの直接確定 12 件、削除と再入力 9 件、取消とその後の確定 2 件、空白挿入 1 件です。長さ境界の 240 件は一致しました。

Windows での実モデル検証では、`kyouhaOSdemojiwonyuuryokusuru` が Space 後に「今日はOS絵文字を入力する」になりました。オフラインでは同じ誤候補を意図的に注入して、取消後に残るかを検査しています。モデルがその誤候補を自発的に出すかは実モデル検証の対象です。

これらは不具合を見つけやすいように選んだ条件です。1つの原因で多数のケースが失敗することがあります。照合率は日常入力全体の正答率を表しません。

## 公開問題集の再生

[Capitata / IME Benchmark system](https://github.com/Capitata-dev/ime-benchmark-system/tree/8f090228dc45e43ff7456a489544da1457d12e40) の cycle 3 を使用します。独自問題は CC BY 4.0、AJIMEE は CC BY-SA 3.0、Mozc は BSD-3-Clause です。問題集を別途取得し、問題や正答を辞書や学習データには取り込みません。

```sh
git clone https://github.com/Capitata-dev/ime-benchmark-system ../ime-benchmark-system
git -C ../ime-benchmark-system checkout --detach 8f090228dc45e43ff7456a489544da1457d12e40
python3 scripts/benchmark_ime.py ../ime-benchmark-system --output japanese.json
python3 scripts/benchmark_ime.py ../ime-benchmark-system --mixed --output mixed.json
```

生成済みの lexicon.tsv と preview.tsv があるディレクトリを --data で指定できます。既定値は data/ です。Workspace tests を手動実行すると辞書を公開データから生成し、集計だけを成果物に保存します。辞書のハッシュが違う結果は区別してください。

- 日本語2,298問と英字混在の空白なし1,137問を別々に集計します。同一セット内で打鍵・前文・正答群がすべて等しい重複だけを除きます。
- 空の一時プロファイルで1打鍵ずつ入力します。正答をエンジンに渡さず、入力直後の表示と Space 直後の表示を許容表記のいずれかと完全一致で比較します。複数文節では全文候補リストがないため、上位5件の集計にも第一候補だけを使います。
- empty_updates は入力の途中で表示が空だった打鍵数です。遅延は Rust エンジン内の処理時間で、UI と IPC は含みません。
- 既定では推論を無効化します。--models は既存の評価と同じループバック上の Ollama と Zenz に公開問題を送信します。90ms 間隔で打鍵し、最終打鍵から約450ms後に Space を押します。モデル起動時の疎通失敗はエラーにします。
- Windows の公式ランナーによる確定後の評価や、表記揺れの判定 A を含む公開スコアとは直接比較できません。公開問題は開発用の観測値として扱い、汎化性能の確認には未使用の問題を別に用意します。


### 文脈問題の候補評価

Tailscale のサブ機で推論する場合は、インストール済みの設定を明示して実行します。公開問題の読みと前文を設定先の LLM と Zenz に送ります。入力中は辞書を使い、Space で両モデルを呼び出します。結果にはモデル名と接続方式を記録します。

文脈付きのかな変換では、Zenz の全文候補を最大120ms待って辞書候補と一緒に LLM に渡します。LLM の実行中に届いた Zenz 候補も、追加の待ち時間なしで候補に残します。第一候補を決めた後、文中の同音語から周囲の表記を保った別候補を作ります。

```sh
python3 scripts/benchmark_ime.py ../ime-benchmark-system \
  --context-config "$HOME/Library/Application Support/MojiWeave/ai-ime.local.json" \
  --output context-tailscale.json
```

人名の初回変換を測る場合は、公開問題の日本語 C から人名を含む 33 問を選びます。

```sh
python3 scripts/benchmark_ime.py ../ime-benchmark-system \
  --people --context-config "$HOME/Library/Application Support/MojiWeave/ai-ime.local.json" \
  --verify-commit --output people.json
```

`people.first` は Space の第一候補に正解表記が含まれた人名数です。1 問に複数の人名があれば個別に数えます。正解表記は集計にだけ使います。文全体の一致数は `counts`、単一文節の上位 5 候補に正解表記が含まれた件数は `people.single_clause_top5` で確認できます。複数文節の候補の組み合わせは集計対象外です。`people.repairs` は同じ変換結果に対する人名補正の前後を示します。

人名の測定に `--live-replay` を追加すると、90ms間隔で入力し、句読点で分割された文を Space で再評価します。`sentence_review` は再評価の試行数、採用数、入力中の表示から文全体の正誤が変わった件数を示します。採用数には表示が変わらなかった場合も含みます。

Mac 上の Ollama だけで測る場合は以下を使います。

```sh
python3 scripts/benchmark_ime.py ../ime-benchmark-system --context-model gemma4:e2b --output context.json
```

ローカルの Ollama に指定したモデルを読み込んで、c3_jactx の200問を再生します。入力中は辞書のみを使い、Space で前文・読み・最大8件の候補を送ります。Zenz は無効です。候補に適切な表記がない場合はモデルが新しい表記を生成できます。エンジンは最大2秒待ち、応答が間に合わない場合や出力の検査に失敗した場合は通常の候補を使います。

`model_results` は単一文節で AI 候補が先頭になった件数、`model_exact` はそのうち正答と一致した件数です。全200問の正答数は `counts.c3_jactx` の `space_exact` で確認します。辞書のみの比較には既定の実行結果の同じ行を使います。

`--context-config` または `--context-model` に `--live-replay` を追加すると、90ms間隔で打鍵し、入力中の先読みも有効にします。最終打鍵の約90ms後に Space を押します。前文は Space でモデルに渡し、入力開始時の文脈は端末内で使います。

`multi_clause` は Space 後に複数文節になった件数、`unchanged_at_space` は入力直後と Space 直後の表示が同じ件数です。モデルの呼び出し回数はこれらの値からは分かりません。各試行は一時プロファイルで行い、Space 直後の候補を採点します。

`--verify-commit` を付けると、全問の Space 後の状態を保持し、再生終了後に各セッションで Enter を押します。確定による学習が後続の変換に影響するのを避けるためです。`commit_exact` は確定文字列の完全一致数、`commit_mismatches` は Space 直後の表示と確定文字列が異なった件数です。

文脈問題の `context_attempts` は、Space 処理中に文脈評価の呼び出しを試みた問題数です。キャッシュだけで結果が得られた場合は含みません。`context_answers` は、そのうち待ち時間内に有効な応答を受け取った件数です。`before_llm_us_p50_p95_p99` は Zenz の待機と候補の準備を含む LLM 起動前の時間、`llm_wait_us_p50_p95_p99` は起動から応答または待機終了までの時間です。いずれもエンジン側の経過時間をマイクロ秒で集計します。

### 文脈候補の統合採点

文脈付き変換では、モデルが実際に出力した表記のトークン確率の幾何平均を使います。辞書の全文探索で得た候補は、コスト順の順位に応じて加点します。Gemma と Zenz の表記が一致したときは両方の点を加えます。確率を返さないモデルも使えます。初期の重みは、Gemma が 0.65 + 0.35 × 確率、Zenz が 0.5 + 0.35 × 確率、辞書が 0.2 ÷ 順位です。順位は1から数え、確率が欠けたときは Gemma で1、Zenz で0を使います。

`ranking_changes` は、同じ推論の Gemma の出力と Space 直後の表示が異なった件数です。そのうち完全一致に改善した件数を `ranking_improved`、完全一致から外れた件数を `ranking_regressed` に記録します。比較対象は有効な文脈変換結果があった問題です。
