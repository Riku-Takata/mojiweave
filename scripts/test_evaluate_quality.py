import unittest

from evaluate_quality import gate, score


class QualityGate(unittest.TestCase):
    def check(self, first, second="123"):
        rows = [
            dict(group="literal", input="3.14", expected="3.14", actual=first),
            dict(group="literal", input="123", expected="123", actual=second),
        ]
        known = {("literal", "3.14"): ("3.14", "3。14")}
        return score(rows, known, {"literal": 2})

    def test_known_is_visible_and_strict_fails(self):
        counts = self.check("3。14")
        self.assertEqual(counts["literal"]["known"], 1)
        self.assertFalse(gate(counts, "offline", False))
        self.assertTrue(gate(counts, "offline", True))

    def test_same_failure_count_different_input(self):
        counts = self.check("3.14", "12")
        self.assertEqual(counts["literal"]["resolved"], 1)
        self.assertEqual(counts["literal"]["new"], 1)
        self.assertTrue(gate(counts, "offline", False))

    def test_changed_failure_and_stale_baseline(self):
        self.assertTrue(gate(self.check("314"), "offline", False))
        fixed = self.check("3.14")
        self.assertTrue(gate(fixed, "offline", False))
        self.assertFalse(gate(fixed, "offline", True))

    def test_missing_cases_and_duplicate_ids(self):
        row = dict(group="preview", input="ka", expected="か", actual="か")
        for rows in ([], [row], [row, row]):
            with self.assertRaises(ValueError):
                score(rows, {}, {"preview": 2})
        with self.assertRaises(ValueError):
            score([row], {("preview", "ki"): ("き", "ki")}, {"preview": 1})

    def test_token_checks_do_not_require_a_specific_kanji_spelling(self):
        rows = [
            dict(group="mixed", input="kyouhaiOS", expected="iOS", actual="きょうはiOS"),
            dict(group="mixed", input="iOS", expected="iOS", actual="いOS"),
            dict(group="preview", input="kyou", expected="きょう|今日", actual="今日"),
        ]
        counts = score(rows, {}, {"mixed": 2, "preview": 1})
        self.assertEqual([r["status"] for r in rows], ["pass", "new", "pass"])
        self.assertTrue(gate(counts, "offline", False))
        self.assertFalse(gate(counts, "models", False))
        self.assertTrue(gate(counts, "models", True))


if __name__ == "__main__":
    unittest.main()
