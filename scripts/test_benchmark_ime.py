import tempfile
import unittest
from pathlib import Path

from benchmark_ime import cases, percentiles, summarize


class Replay(unittest.TestCase):
    def test_distinct_contexts_alternate_forms_and_duplicates(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            (folder / "c3_jactx.context.tsv").write_text(
                "1\t前文甲\n2\t前文乙\n3\t前文乙\n", encoding="utf8")
            (folder / "c3_jactx.tsv").write_text(
                "ctx\t1\tsikou\t思考\nctx\t2\tsikou\t試行\tしこう\n"
                "ctx\t3\tsikou\t試行\tしこう\n", encoding="utf8")
            rows = list(cases(folder, ["c3_jactx"]))
        self.assertEqual(len(rows), 2)
        results = [{"live": "思考", "space": "思考", "choices": ["思考"]},
                   {"live": "しこう", "space": "思考", "choices": ["思考", "試行"]}]
        self.assertEqual(summarize(rows, results)["total"], [2, 2, 1, 2])
        with self.assertRaises(ValueError):
            summarize(rows, results[:1])

    def test_latency_nearest_rank(self):
        self.assertEqual(percentiles(range(100, 0, -1)), [50, 95, 99])


if __name__ == "__main__":
    unittest.main()
