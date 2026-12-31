[MojiWeave](../README.md) / [ドキュメント](README.md)

# 変換の流れ

確定前の入力はセッションごとに管理します。変換の不具合を調べるときは、入力中の表示、Space で開いた候補、Enter で確定した文字のどこで差が出たかを分けて確認します。

## 入力中の表示

1. [romaji.rs](../crates/ime-engine/src/romaji.rs) の `smart_live_preview` はローマ字からひらがな、英字、技術略語の表示を組み立てます。
2. [composition.rs](../crates/ime-engine/src/session/composition.rs) は句読点、連続する大文字、長文の区切りを扱います。`WINDOW_KANA` は 72 で、条件を満たした位置までの表示を未確定のまま保持し、続きの入力を処理します。Backspace で境界を越えると前の部分も編集できます。
3. [live.rs](../crates/ime-engine/src/session/live.rs) は学習済みの語や短い語の辞書を参照します。zenz が有効な場合は、助詞や句読点などの区切りでバックグラウンド変換を試みます。入力より先の予測や不自然に短い結果が表示されないよう検査します。

## 先読みと候補生成

`schedule_speculative_prefetch` は文節境界などの条件に応じて、即時または 180 ミリ秒の待機後に変換を先読みします。先読みと通常変換は最大 512 件のキャッシュを共有し、容量を超えると最も長く使われていない項目を除きます。

- **Space** で通常変換を始めます。[convert.rs](../crates/ime-engine/src/session/convert.rs) はスニペットや学習結果を確認し、先読み結果が使えなければ設定に応じて文節変換とかな漢字変換を並行して試みます。`ime` や `vram` など登録済みの略語、辞書の同音異義語、顔文字、絵文字、かな、元の英字も候補になります。
- **Tab** は変換前に人名辞書から姓と名の分割を試みます。詳しくは[人名変換の操作](usage.md)を参照してください。
- **変換中** は左右キーで文節を移動します。Space や下矢印で別候補を求めたとき、必要に応じて `generate_alternatives` が前後の文節や読みを使って候補を取得します。

[状態管理](../crates/ime-engine/src/session/state.rs)の `plan_conversion` が処理を選び、[セッション制御](../crates/ime-engine/src/session/mod.rs)が候補生成を呼び出します。結果を反映する前に、その要求が現在の入力に対するものかを `accept_request` で判定します。セッションのリセット後に届いた古い応答は破棄されます。

## 確定と学習

- **通常の確定** では表示した文字列を優先します。選んだ表記をメモリ内で学習し、ファイルと SQLite への書き込みは [persistence.rs](../crates/ime-engine/src/session/persistence.rs) のワーカーに渡します。
- **変換のやり直し** では、Esc や Backspace で変換を取り消した直後に読みを分けて確定すると、条件に合う場合に元の読みと結合した表記を学習します。
- **候補の選び直し** では、初回提案と確定した表記が異なる場合に、採用した候補と却下した候補の組を保存します。保存対象と除外条件は[学習データとプライバシー](data.md)を参照してください。

[変換評価のデータと実行方法](../crates/ime-engine/testdata/README.md)では、外部モデルを使わずに候補の順位を検証できます。
