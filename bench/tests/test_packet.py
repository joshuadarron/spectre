import os
import tempfile
import unittest
from unittest import mock

import support
import grades
import packet


def answers_in(items):
    return [answer for item in items for answer in item["answers"]]


class Build(unittest.TestCase):
    def records(self):
        return [
            support.record("before", 1, "q01", ["It stops a hunt."]),
            support.record("before", 2, "q01", ["It stops  a hunt.\n"]),
            support.record("after", 1, "q01", ["It stops a hunt."]),
            support.record("after", 2, "q01", ["It ends a hunt."]),
            support.record("after", 1, "m01", ["Put it down.", None]),
        ]

    def test_an_answer_given_in_many_runs_is_sent_to_the_grader_once(self):
        _, items = packet.build(self.records(), support.KEY, {})
        q01 = [item for item in items if item["qid"] == "q01"][0]
        self.assertEqual(sorted(" ".join(answer["answer"].split()) for answer in q01["answers"]), ["It ends a hunt.", "It stops a hunt."])
        self.assertEqual(len(answers_in(items)), 4)

    def test_the_mapping_covers_every_answer_of_every_run(self):
        mapping, _ = packet.build(self.records(), support.KEY, {})
        self.assertEqual(len(mapping), 6)
        where = sorted((entry["tag"], entry["run"], entry["id"], entry["turn"]) for entry in mapping.values())
        self.assertEqual(
            where,
            [("after", 1, "m01", 0), ("after", 1, "m01", 1), ("after", 1, "q01", 0), ("after", 2, "q01", 0), ("before", 1, "q01", 0), ("before", 2, "q01", 0)],
        )
        for entry in mapping.values():
            self.assertEqual(entry["model"], "gemma")
            self.assertEqual(len(entry["cache"]), 64)

    def test_every_answer_in_the_mapping_is_either_in_the_packet_or_in_the_cache(self):
        records = self.records()
        first, _ = packet.build(records, support.KEY, {})
        cached = [entry["cache"] for entry in first.values() if entry["tag"] == "before"]
        cache = {key: {"score": 2, "false_claim": False} for key in cached}
        mapping, items = packet.build(records, support.KEY, cache)
        in_packet = {answer["aid"] for answer in answers_in(items)}
        for entry in mapping.values():
            self.assertTrue(entry["cache"] in cache or grades.aid_of(entry["cache"]) in in_packet)

    def test_an_answer_whose_grade_is_cached_is_left_out_of_the_packet(self):
        records = self.records()
        first, _ = packet.build(records, support.KEY, {})
        stops = [entry["cache"] for entry in first.values() if entry["tag"] == "before"][0]
        _, items = packet.build(records, support.KEY, {stops: {"score": 2, "false_claim": False}})
        self.assertNotIn("It stops a hunt.", [answer["answer"] for answer in answers_in(items)])
        self.assertIn("It ends a hunt.", [answer["answer"] for answer in answers_in(items)])

    def test_a_question_with_nothing_left_to_grade_is_not_in_the_packet(self):
        records = self.records()
        first, _ = packet.build(records, support.KEY, {})
        cache = {entry["cache"]: {"score": 2, "false_claim": False} for entry in first.values() if entry["id"] == "q01"}
        _, items = packet.build(records, support.KEY, cache)
        self.assertEqual({item["qid"] for item in items}, {"m01"})

    def test_changing_a_key_entry_sends_its_cached_answers_to_the_grader_again(self):
        records = self.records()
        first, _ = packet.build(records, support.KEY, {})
        cache = {entry["cache"]: {"score": 2, "false_claim": False} for entry in first.values()}
        self.assertEqual(packet.build(records, support.KEY, cache)[1], [])
        changed = dict(support.KEY, q01=[dict(support.KEY["q01"][0], reference="It ends a hunt that is under way.")])
        _, items = packet.build(records, changed, cache)
        self.assertEqual({item["qid"] for item in items}, {"q01"})
        self.assertEqual(len(answers_in(items)), 2)

    def test_a_turn_with_no_answer_is_graded_as_no_answer(self):
        _, items = packet.build(self.records(), support.KEY, {})
        second = [item for item in items if item["qid"] == "m01" and item["turn"] == 1][0]
        self.assertEqual(second["answers"][0]["answer"], "(no answer: timeout)")
        self.assertEqual(second["earlier_player_message"], "how do I use salt?")

    def test_the_packet_does_not_say_where_an_answer_came_from(self):
        _, items = packet.build(self.records(), support.KEY, {})
        for answer in answers_in(items):
            self.assertEqual(sorted(answer), ["aid", "answer"])

    def test_a_record_without_a_run_number_counts_as_run_one(self):
        old = {"tag": "before", "model": "gemma", "id": "q01", "turns": [{"answer": "It stops a hunt."}]}
        mapping, _ = packet.build([old], support.KEY, {})
        self.assertEqual(mapping["a0000"]["run"], 1)


class Main(unittest.TestCase):
    """The command itself, against the real answer key."""

    def setUp(self):
        self.folder = tempfile.TemporaryDirectory()
        self.addCleanup(self.folder.cleanup)
        self.runs = self.folder.name
        self.results = os.path.join(self.runs, "results.jsonl")
        self.cache = os.path.join(self.runs, "grade-cache.json")
        support.write_results(self.results, [support.record("before", run, "q01", ["It stops a hunt from starting."]) for run in (1, 2)])

    def packet(self, cache=None):
        with mock.patch("sys.argv", ["packet.py", "--results", self.results, "--cache", cache or self.cache]):
            return support.quiet(packet.main)[1]

    def test_it_writes_the_mapping_and_one_answer_to_grade(self):
        printed = self.packet()
        self.assertIn("2 answers recorded, 1 to grade", printed)
        self.assertEqual(len(support.read_json(os.path.join(self.runs, "mapping.json"))), 2)
        items = support.read_json(os.path.join(self.runs, "packet-1.json"))
        self.assertEqual(len(answers_in(items)), 1)
        self.assertEqual(items[0]["key"]["question"], "what does the crucifix do?")

    def test_when_every_grade_is_cached_no_packet_is_left_to_grade(self):
        self.packet()
        aid = answers_in(support.read_json(os.path.join(self.runs, "packet-1.json")))[0]["aid"]
        support.write_json(os.path.join(self.runs, "grades-1.json"), [{"aid": aid, "score": 2, "false_claim": False}])
        grades.fold(self.runs, self.cache, say=lambda line: None)
        printed = self.packet()
        self.assertIn("0 to grade", printed)
        self.assertFalse(os.path.exists(os.path.join(self.runs, "packet-1.json")))
        self.assertEqual(len(support.read_json(os.path.join(self.runs, "mapping.json"))), 2)

    def grade_the_packet(self):
        aid = answers_in(support.read_json(os.path.join(self.runs, "packet-1.json")))[0]["aid"]
        support.write_json(os.path.join(self.runs, "grades-1.json"), [{"aid": aid, "score": 2, "false_claim": False}])

    def test_grades_still_in_the_folder_are_folded_and_set_aside_before_a_new_packet(self):
        self.packet()
        self.grade_the_packet()
        printed = self.packet()
        self.assertIn("0 to grade", printed)
        self.assertEqual(len(support.read_json(self.cache)), 1)
        self.assertFalse(os.path.exists(os.path.join(self.runs, "grades-1.json")))
        self.assertEqual(os.listdir(os.path.join(self.runs, "folded")), ["grades-1.json"])

    def test_a_new_cache_is_not_filled_from_the_old_graders_files(self):
        self.packet()
        self.grade_the_packet()
        grades.fold(self.runs, self.cache, say=lambda line: None)
        fresh = os.path.join(self.runs, "new-grader.json")
        printed = self.packet(fresh)
        self.assertIn("1 to grade", printed)
        self.assertFalse(os.path.exists(fresh))

    def test_a_mapping_from_an_older_packet_does_not_stop_a_new_one(self):
        support.write_json(os.path.join(self.runs, "mapping.json"), {"a0000": {"tag": "before", "model": "gemma", "id": "q01", "turn": 0}})
        support.write_json(os.path.join(self.runs, "grades-1.json"), [{"aid": "a0000", "score": 2, "false_claim": False}])
        self.assertIn("1 to grade", self.packet())

    def test_results_that_are_not_there_stop_it_with_a_plain_message(self):
        os.remove(self.results)
        with self.assertRaises(SystemExit) as stopped:
            self.packet()
        self.assertIn("are not there", str(stopped.exception))


if __name__ == "__main__":
    unittest.main()
