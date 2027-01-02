import os
import tempfile
import unittest

import support
import grades
import packet
import score


class Score(unittest.TestCase):
    def setUp(self):
        self.folder = tempfile.TemporaryDirectory()
        self.addCleanup(self.folder.cleanup)
        self.runs = self.folder.name
        self.cache = os.path.join(self.runs, "grade-cache.json")
        records = [
            support.record("before", 1, "q01", ["It stops a hunt from starting."]),
            support.record("before", 2, "q01", ["It ends a hunt."]),
            support.record("before", 1, "q02", ["It depends on the ghost it copies."]),
            support.record("before", 2, "q02", ["It depends on the ghost it copies."]),
        ]
        support.write_results(os.path.join(self.runs, "results.jsonl"), records)
        mapping, items = packet.build(records, grades.load_key(), {})
        support.write_json(os.path.join(self.runs, "mapping.json"), mapping)
        self.aids = {answer["answer"]: answer["aid"] for item in items for answer in item["answers"]}

    def grade(self, answers):
        marks = [{"aid": self.aids[answer], "score": score_, "false_claim": score_ == 0, "declined": False, "why": ""} for answer, score_ in answers.items()]
        support.write_json(os.path.join(self.runs, "grades-1.json"), marks)

    def score(self, *more):
        return support.quiet(score.main, ["--runs", self.runs, "--cache", self.cache] + list(more))[1]

    def test_it_adds_up_every_run_of_a_tag_from_one_grade_per_distinct_answer(self):
        self.grade({"It stops a hunt from starting.": 2, "It ends a hunt.": 0, "It depends on the ghost it copies.": 2})
        printed = self.score()
        # 2 + 0 + 2 + 2 of 8 points, over two runs.
        self.assertRegex(printed, r"before\s+gemma\s+2\s+75\.0%\s+1\s+1")
        self.assertIn("wrong: q01", printed)
        self.assertIn("false claims: q01", printed)

    def test_the_grades_are_kept_in_the_cache_file(self):
        self.grade({"It stops a hunt from starting.": 2, "It ends a hunt.": 0, "It depends on the ghost it copies.": 2})
        self.score()
        os.remove(os.path.join(self.runs, "grades-1.json"))
        self.assertEqual(len(support.read_json(self.cache)), 3)
        self.assertIn("75.0%", self.score())

    def test_an_answer_with_no_grade_stops_the_count(self):
        self.grade({"It stops a hunt from starting.": 2})
        with self.assertRaises(SystemExit) as stopped:
            self.score()
        self.assertIn("3 answers have no grade yet", str(stopped.exception))

    def test_a_score_below_the_floor_exits_with_an_error(self):
        self.grade({"It stops a hunt from starting.": 2, "It ends a hunt.": 0, "It depends on the ghost it copies.": 2})
        with self.assertRaises(SystemExit):
            self.score("--at-least", "80")
        self.score("--at-least", "70")


if __name__ == "__main__":
    unittest.main()
