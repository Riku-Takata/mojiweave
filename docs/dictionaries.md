[MojiWeave](../README.md) / [ドキュメント](README.md)

# 辞書の導入と更新

人名・同音異義語の候補には `data/lexicon.tsv`、短い語の入力中の変換には `data/preview.tsv` を使います。以下はリポジトリ直下で実行してください。

## 読みと人名の辞書

- **macOS**: `./macos/build-and-install.sh` が初回に Python 3 で辞書を取得し、端末内で `data/lexicon.tsv` を生成します。自動取得を省く場合は `MOJIWEAVE_DOWNLOAD_LEXICON=0` を指定します（辞書なしでも通常変換は動作します）。更新時は `python3 scripts/build_lexicon.py` 後に再インストールします。
- **Windows**: リポジトリ直下で `python scripts/build_lexicon.py` を実行後、エンジンを再起動します。
- 取得済みの `JMdict_e.gz` と `JMnedict.xml.gz` がある場合は `--source-dir` で指定できます。同じ場所に `kanjidic2.xml.gz` があれば音読み・訓読みも取り込みます。

## 短い語のライブ変換

**短い語のライブ変換**では、読みが一致した単語や複合語、助詞でつながる短文を端末内で照合します。入力した範囲だけを表示し、Space で別候補を選べます。未入力の語尾は予測しません。`AI_IME_LIVE_CONVERT=0` で無効にできます。

macOS のインストーラーは初回に `data/preview.tsv` も生成します。Windows では辞書生成後に `python scripts/build_preview.py` を実行します。更新には同じスクリプトを実行して再インストールまたは再起動してください。生成時に [Mozc の辞書](https://github.com/google/mozc/tree/83e3c2bc7dd937cdfaeefc12dffce68a1e4a58bb/src/data/dictionary_oss) のコストと [Vim 日本語ヘルプ](https://github.com/vim-jp/vimdoc-ja/tree/ce6b8e31b06ece5d372e54829a70fd53500af6a0/doc) の複合語出現回数を使います。これらの取得は生成時のみで、ローカルに保存したファイルは `--source-dir` で指定できます。索引は Git 管理外です。生成できなかった場合も従来の変換は利用できます。

## 全文候補の生成

`python3 scripts/build_preview.py` は `preview.tsv` と同じディレクトリに `sentence.tsv` を生成します。既存の辞書を使う端末では一度このコマンドを実行し、macOS では再インストール、Windows ではエンジンを再起動します。

Space で4〜40文字のかなを変換するとき、読みごとに最大8件の表記と Mozc の単語コストを使います。各位置で合計コストが小さい8件までを残し、助詞や辞書にない部分はかなのまま保持できます。単語のコストに加え、かなをそのまま残す場合のコストをエンジン側で設定しています。既存の候補に続けて全文候補を追加します。索引がない環境でも従来の変換を使えます。

## 辞書の出典と利用条件

> `data/lexicon.tsv` は [JMdict](https://www.edrdg.org/jmdict/j_jmdict.html) 、[JMnedict](https://www.edrdg.org/enamdict/enamdict_doc.html)、[KANJIDIC2](https://www.edrdg.org/kanjidic/kanjidic2.html) からの派生データ（Git 管理外）です。原辞書の著作権は Electronic Dictionary Research and Development Group に帰属し、[EDRDG の利用条件](https://www.edrdg.org/edrdg/licence.html) と [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/) が適用されます。

- `data/emoticon.tsv` および `data/emoji_data.tsv` は [google/mozc](https://github.com/google/mozc)（BSD-3-Clause License）のオープンソース辞書データを利用しています。
- ローカル辞書（`data/lexicon.tsv`）の生成元データには [EDRDG](https://www.edrdg.org/) の JMdict / JMnedict / KANJIDIC2（CC BY-SA 4.0）を利用しています。
