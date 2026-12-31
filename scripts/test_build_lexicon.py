"""Offline fixtures for the optional dictionary installer."""
import io
import unittest

from build_lexicon import build


class LexiconTest(unittest.TestCase):
    def test_grammar_index_from_parts_of_speech(self):
        words = io.StringIO("""<JMdict>
        <entry><r_ele><reb>ます</reb></r_ele><sense><pos>auxiliary verb</pos></sense></entry>
        <entry><r_ele><reb>ね</reb><re_pri>ichi1</re_pri></r_ele><sense><pos>particle</pos></sense></entry>
        </JMdict>""")
        output = io.StringIO()
        build(words, io.StringIO("<names/>"), output)
        self.assertIn("ました\taux\tました", output.getvalue())
        self.assertIn("ね\tparticle\tね", output.getvalue())

    def test_kanji_readings(self):
        kanji = io.StringIO("""<kanjidic2><character><literal>書</literal><misc><grade>2</grade></misc>
        <reading_meaning><rmgroup><reading r_type="ja_on">ショ</reading>
        <reading r_type="ja_kun">か.く</reading></rmgroup></reading_meaning>
        </character></kanjidic2>""")
        out = io.StringIO()
        build(io.StringIO("<words/>"), io.StringIO("<names/>"), out, kanji)
        self.assertEqual(out.getvalue().splitlines(), ["かく\tkanji\t書く", "しょ\tkanji\t書"])

    def test_restricted_readings_priorities_and_name_types(self):
        words = io.StringIO("""<JMdict>
            <entry><k_ele><keb>合う</keb></k_ele><k_ele><keb>会う</keb><ke_pri>ichi1</ke_pri></k_ele>
            <r_ele><reb>あう</reb></r_ele><r_ele><reb>おう</reb><re_restr>合う</re_restr></r_ele></entry>
            <entry><k_ele><keb>合う</keb></k_ele><r_ele><reb>あう</reb></r_ele></entry>
        </JMdict>""")
        names = io.StringIO("""<!DOCTYPE JMnedict [
            <!ENTITY surname "family or surname">
            <!ENTITY person "full name of a particular person">
            <!ENTITY given "given name or forename, gender not specified">
        ]><JMnedict>
            <entry><k_ele><keb>山田</keb></k_ele><k_ele><keb>山多</keb></k_ele>
            <r_ele><reb>やまだ</reb></r_ele><trans><name_type>&surname;</name_type></trans></entry>
            <entry><k_ele><keb>山田花</keb></k_ele><r_ele><reb>やまだはな</reb></r_ele>
            <trans><name_type>&person;</name_type></trans></entry>
            <entry><k_ele><keb>花</keb></k_ele><r_ele><reb>はな</reb></r_ele>
            <trans><name_type>&given;</name_type></trans></entry>
        </JMnedict>""")
        out = io.StringIO()
        self.assertEqual(build(words, names, out), 5)
        self.assertEqual(out.getvalue().splitlines(), [
            "あう\tword\t会う\t合う", "おう\tword\t合う", "はな\tgiven\t花",
            "やまだ\tsurname\t山田\t山多", "やまだはな\tperson\t山田花",
        ])


if __name__ == "__main__":
    unittest.main()
