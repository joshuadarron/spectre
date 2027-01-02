import os
import tempfile
import unittest

import support
import grades
import packet


class CacheKey(unittest.TestCase):
    def test_the_same_key_entry_and_answer_give_the_same_hash(self):
        entry = support.KEY["q01"][0]
        self.assertEqual(grades.cache_key(entry, "It stops a hunt."), grades.cache_key(dict(entry), "It stops a hunt."))

    def test_whitespace_in_the_answer_does_not_change_the_hash(self):
        entry = support.KEY["q01"][0]
        self.assertEqual(grades.cache_key(entry, "It stops\n  a hunt. "), grades.cache_key(entry, "It stops a hunt."))

    def test_the_order_of_fields_in_the_key_entry_does_not_change_the_hash(self):
        entry = support.KEY["q01"][0]
        turned = dict(reversed(list(entry.items())))
        self.assertEqual(grades.cache_key(entry, "x"), grades.cache_key(turned, "x"))

    def test_a_different_answer_gives_a_different_hash(self):
        entry = support.KEY["q01"][0]
        self.assertNotEqual(grades.cache_key(entry, "It stops a hunt."), grades.cache_key(entry, "It ends a hunt."))

    def test_changing_the_key_entry_gives_a_different_hash(self):
        entry = support.KEY["q01"][0]
        changed = dict(entry, reference="It ends a hunt that is under way.")
        self.assertNotEqual(grades.cache_key(entry, "It stops a hunt."), grades.cache_key(changed, "It stops a hunt."))

    def test_text_cannot_move_between_the_key_entry_and_the_answer(self):
        self.assertNotEqual(grades.cache_key({"question": "a"}, 'b"'), grades.cache_key({"question": 'a"'}, "b"))


class Fold(unittest.TestCase):
    def setUp(self):
        self.folder = tempfile.TemporaryDirectory()
        self.addCleanup(self.folder.cleanup)
        self.runs = self.folder.name
        self.cache = os.path.join(self.runs, "grade-cache.json")
        records = [support.record("before", 1, "q01", ["It stops a hunt."]), support.record("before", 1, "q02", ["Yes."])]
        self.mapping, self.items = packet.build(records, support.KEY, {})
        support.write_json(os.path.join(self.runs, "mapping.json"), self.mapping)
        self.aids = [answer["aid"] for item in self.items for answer in item["answers"]]

    def grade(self, aid, score=2, **more):
        return dict({"aid": aid, "score": score, "false_claim": False, "declined": False, "why": "ok"}, **more)

    def fold(self):
        return grades.fold(self.runs, self.cache, say=lambda line: None)

    def test_grades_are_stored_under_the_cache_key_of_their_answer(self):
        support.write_json(os.path.join(self.runs, "grades-1.json"), [self.grade(self.aids[0], 2), self.grade(self.aids[1], 0, false_claim=True)])
        cache = self.fold()
        by_question = {where["id"]: cache[where["cache"]] for where in self.mapping.values()}
        self.assertEqual(by_question["q01"]["score"], 2)
        self.assertEqual(by_question["q02"]["score"], 0)
        self.assertTrue(by_question["q02"]["false_claim"])
        self.assertEqual(support.read_json(self.cache), cache)

    def test_grades_from_several_files_are_all_kept(self):
        support.write_json(os.path.join(self.runs, "grades-1.json"), [self.grade(self.aids[0])])
        support.write_json(os.path.join(self.runs, "grades-2.json"), [self.grade(self.aids[1])])
        self.assertEqual(len(self.fold()), 2)

    def test_a_grade_for_an_answer_that_is_not_in_the_mapping_is_left_out(self):
        support.write_json(os.path.join(self.runs, "grades-1.json"), [self.grade("a0000"), self.grade("g000000000000")])
        self.assertEqual(self.fold(), {})

    def test_a_grade_with_no_usable_score_is_left_out(self):
        bad = [
            self.grade(self.aids[0], 3),
            self.grade(self.aids[0], "2"),
            self.grade(self.aids[0], True),
            {"aid": self.aids[1], "score": 2},
            {"aid": self.aids[1], "score": 2, "false_claim": "no"},
            "not a grade",
        ]
        support.write_json(os.path.join(self.runs, "grades-1.json"), bad)
        self.assertEqual(self.fold(), {})

    def test_a_corrected_grade_replaces_the_cached_one(self):
        support.write_json(os.path.join(self.runs, "grades-1.json"), [self.grade(self.aids[0], 2)])
        self.fold()
        support.write_json(os.path.join(self.runs, "grades-1.json"), [self.grade(self.aids[0], 1)])
        self.assertEqual(list(self.fold().values())[0]["score"], 1)

    def test_a_grades_file_left_from_an_earlier_packet_cannot_grade_other_answers(self):
        support.write_json(os.path.join(self.runs, "grades-1.json"), [self.grade(aid) for aid in self.aids])
        # The answers change, a new packet is made, and the old grades file is still there.
        records = [support.record("before", 1, "q01", ["It ends a hunt."]), support.record("before", 1, "q02", ["No."])]
        mapping, _ = packet.build(records, support.KEY, {})
        support.write_json(os.path.join(self.runs, "mapping.json"), mapping)
        self.assertEqual(self.fold(), {})

    def test_a_mapping_without_cache_keys_is_refused(self):
        support.write_json(os.path.join(self.runs, "mapping.json"), {"a0000": {"tag": "before", "model": "gemma", "id": "q01", "turn": 0}})
        with self.assertRaises(ValueError):
            self.fold()


class Stale(unittest.TestCase):
    def setUp(self):
        self.folder = tempfile.TemporaryDirectory()
        self.addCleanup(self.folder.cleanup)
        self.results = os.path.join(self.folder.name, "results.jsonl")
        self.key = os.path.join(self.folder.name, "key.json")
        self.records = [support.record("before", 1, "q01", ["It stops a hunt."])]
        support.write_results(self.results, self.records)
        self.write_key(support.KEY)
        self.mapping, _ = packet.build(self.records, support.KEY, {})

    def write_key(self, key):
        support.write_json(self.key, [{"id": qid, "turns": turns} for qid, turns in key.items()])

    def test_a_mapping_made_from_these_results_and_this_key_is_not_stale(self):
        self.assertFalse(grades.stale(self.mapping, self.results, self.key))

    def test_a_mapping_is_stale_once_the_key_entry_changes(self):
        self.write_key(dict(support.KEY, q01=[dict(support.KEY["q01"][0], reference="Something else.")]))
        self.assertTrue(grades.stale(self.mapping, self.results, self.key))

    def test_a_mapping_is_stale_once_more_answers_are_recorded(self):
        support.write_results(self.results, self.records + [support.record("before", 2, "q01", ["It stops a hunt."])])
        self.assertTrue(grades.stale(self.mapping, self.results, self.key))


if __name__ == "__main__":
    unittest.main()
