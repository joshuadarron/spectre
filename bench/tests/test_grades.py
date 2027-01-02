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
            # GRADING.md: a false claim caps the score at 1.
            self.grade(self.aids[1], 2, false_claim=True),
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
        support.write_json(os.path.join(self.runs, "grades-1.json"), [self.grade(self.aids[0])])
        support.write_json(os.path.join(self.runs, "mapping.json"), {"a0000": {"tag": "before", "model": "gemma", "id": "q01", "turn": 0}})
        with self.assertRaises(grades.Problem):
            self.fold()
        self.assertTrue(os.path.exists(os.path.join(self.runs, "grades-1.json")))

    def test_a_folded_grades_file_is_set_aside(self):
        support.write_json(os.path.join(self.runs, "grades-1.json"), [self.grade(self.aids[0])])
        self.fold()
        self.assertFalse(os.path.exists(os.path.join(self.runs, "grades-1.json")))
        self.assertEqual(os.listdir(os.path.join(self.runs, "folded")), ["grades-1.json"])

    def test_a_second_file_of_the_same_name_is_set_aside_next_to_the_first(self):
        for score in (2, 1):
            support.write_json(os.path.join(self.runs, "grades-1.json"), [self.grade(self.aids[0], score)])
            self.fold()
        self.assertEqual(sorted(os.listdir(os.path.join(self.runs, "folded"))), ["grades-1.2.json", "grades-1.json"])

    def test_a_new_cache_does_not_get_the_grades_folded_into_the_old_one(self):
        support.write_json(os.path.join(self.runs, "grades-1.json"), [self.grade(aid) for aid in self.aids])
        self.assertEqual(len(self.fold()), 2)
        # A new grader starts a new cache; the old grader's file is still somewhere under runs/.
        fresh = os.path.join(self.runs, "new-cache.json")
        self.assertEqual(grades.fold(self.runs, fresh, say=lambda line: None), {})
        self.assertFalse(os.path.exists(fresh))

    def test_a_grades_file_that_cannot_be_read_stays_where_it_is(self):
        support.write_json(os.path.join(self.runs, "grades-1.json"), [self.grade(self.aids[0])])
        with open(os.path.join(self.runs, "grades-2.json"), "w", encoding="utf-8") as file:
            file.write("[{")
        with self.assertRaises(grades.Problem):
            self.fold()
        self.assertTrue(os.path.exists(os.path.join(self.runs, "grades-1.json")))
        self.assertFalse(os.path.exists(self.cache))


class Current(unittest.TestCase):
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

    def test_a_mapping_made_from_these_results_and_this_key_is_current(self):
        found = grades.current(self.mapping, self.results, self.key)
        self.assertEqual([row["answer"] for row in found], ["It stops a hunt."])

    def test_a_mapping_is_out_of_date_once_the_key_entry_changes(self):
        self.write_key(dict(support.KEY, q01=[dict(support.KEY["q01"][0], reference="Something else.")]))
        with self.assertRaises(grades.Problem):
            grades.current(self.mapping, self.results, self.key)

    def test_a_mapping_is_out_of_date_once_more_answers_are_recorded(self):
        support.write_results(self.results, self.records + [support.record("before", 2, "q01", ["It stops a hunt."])])
        with self.assertRaises(grades.Problem):
            grades.current(self.mapping, self.results, self.key)

    def test_missing_recorded_answers_are_a_problem_and_not_a_skipped_check(self):
        os.remove(self.results)
        with self.assertRaises(grades.Problem):
            grades.current(self.mapping, self.results, self.key)

    def test_a_record_for_a_question_the_key_does_not_have_is_a_problem(self):
        with self.assertRaises(grades.Problem):
            grades.rows([support.record("before", 1, "q77", ["x"])], support.KEY)

    def test_a_line_that_is_not_a_record_is_a_problem(self):
        for broken in (["q01"], {"id": "q01"}, {"id": "q01", "model": "gemma", "turns": "none"}):
            with self.assertRaises(grades.Problem):
                grades.rows([broken], support.KEY)

    def test_a_turn_with_no_answer_is_marked_as_failed(self):
        found = grades.rows([support.record("before", 1, "m01", ["Put it down.", None])], support.KEY)
        self.assertEqual([row["failed"] for row in found], [False, True])


if __name__ == "__main__":
    unittest.main()
