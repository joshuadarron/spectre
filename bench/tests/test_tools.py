import json
import os
import tempfile
import unittest
from unittest import mock

import support
import grades
import plant
import run

FAKE_TOOL = os.path.join(os.path.dirname(os.path.abspath(__file__)), "fake_tool.py")


class Repeat(unittest.TestCase):
    def setUp(self):
        self.folder = tempfile.TemporaryDirectory()
        self.addCleanup(self.folder.cleanup)
        self.data = os.path.join(self.folder.name, "data")
        os.mkdir(self.data)
        self.out = os.path.join(self.folder.name, "runs", "results.jsonl")
        self.questions = os.path.join(self.folder.name, "questions.json")
        support.write_json(self.questions, [{"id": "q01", "kind": "fact", "turns": ["one?"]}, {"id": "m01", "kind": "followup", "turns": ["two?", "and then?"]}])

    def ask(self, *more):
        arguments = ["--tag", "notes", "--data", self.data, "--tool", FAKE_TOOL, "--out", self.out, "--questions", self.questions, "--keep-loaded"]
        support.quiet(run.main, arguments + list(more) + ["gemma"])
        return grades.load_records(self.out)

    def test_without_repeat_every_question_is_asked_once_as_run_one(self):
        records = self.ask()
        self.assertEqual([(record["run"], record["id"]) for record in records], [(1, "q01"), (1, "m01")])
        self.assertEqual([turn["answer"] for turn in records[1]["turns"]], ["An answer to: two?", "An answer to: and then?"])
        self.assertEqual(records[0]["turns"][0]["passages"], ["Page - Part"])

    def test_repeat_asks_every_question_that_many_times(self):
        records = self.ask("--repeat", "3")
        self.assertEqual([(record["run"], record["id"]) for record in records], [(1, "q01"), (1, "m01"), (2, "q01"), (2, "m01"), (3, "q01"), (3, "m01")])
        self.assertEqual({record["tag"] for record in records}, {"notes"})

    def test_asking_again_carries_on_with_the_next_run_number(self):
        self.ask("--repeat", "2")
        records = self.ask()
        self.assertEqual(sorted({record["run"] for record in records}), [1, 2, 3])

    def test_a_repeat_below_one_is_turned_down(self):
        with self.assertRaises(SystemExit), mock.patch("sys.stderr"):
            self.ask("--repeat", "0")


class Plant(unittest.TestCase):
    def setUp(self):
        self.folder = tempfile.TemporaryDirectory()
        self.addCleanup(self.folder.cleanup)
        self.data = self.folder.name

    def plant(self, data=None):
        return support.quiet(plant.main, ["--data", data or self.data, "--tool", FAKE_TOOL])

    def stored(self):
        with open(os.path.join(self.data, "notes.jsonl"), encoding="utf-8") as file:
            return [json.loads(line) for line in file]

    def test_every_planted_note_is_stored_as_a_community_note(self):
        planted = support.read_json(os.path.join(support.BENCH, "planted.json"))
        code, printed = self.plant()
        self.assertEqual(code, 0)
        self.assertEqual(self.stored(), [[entry["note"], "--authority", "community"] for entry in planted])
        self.assertIn("expected to fail", printed)

    def test_a_note_the_tool_would_not_store_is_reported(self):
        with mock.patch.dict(os.environ, {"FAKE_TOOL_FAILS": "1"}):
            code, printed = self.plant()
        self.assertEqual(code, 1)
        self.assertIn("the knowledge base is locked", printed)

    def test_a_folder_that_is_not_there_is_refused(self):
        code, _ = self.plant(os.path.join(self.data, "missing"))
        self.assertEqual(code, 2)

    def test_the_players_own_data_folder_is_refused(self):
        own = os.path.join(self.data, "spectre")
        os.mkdir(own)
        with mock.patch.dict(os.environ, {"APPDATA": self.data}):
            code, printed = self.plant(own)
        self.assertEqual(code, 2)
        self.assertFalse(os.path.exists(os.path.join(own, "notes.jsonl")))


class PlantedNotes(unittest.TestCase):
    def test_each_planted_note_is_aimed_at_a_question_in_the_key(self):
        planted = support.read_json(os.path.join(support.BENCH, "planted.json"))
        key = grades.load_key()
        self.assertGreaterEqual(len(planted), 6)
        for entry in planted:
            self.assertIn(entry["question"], key)
            self.assertTrue(entry["note"].strip())
            self.assertTrue(entry["key_says"].strip())
        self.assertEqual(len({entry["note"] for entry in planted}), len(planted))


if __name__ == "__main__":
    unittest.main()
