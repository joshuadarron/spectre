import os
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

import support
import gate
import grades
import packet

TEN = ["q%02d" % number for number in range(1, 11)]


def all_right(**changes):
    """One run of ten turns, every one scored 2 unless `changes` says otherwise."""
    run = {name: 2 for name in TEN}
    run.update(changes)
    return run


class GateCase(unittest.TestCase):
    def setUp(self):
        self.folder = tempfile.TemporaryDirectory()
        self.addCleanup(self.folder.cleanup)
        self.runs = self.folder.name

    def gate(self, tags, *more, model="gemma"):
        """Returns (exit code, what was printed) for the gate over these graded runs."""
        cache = support.graded_runs(self.runs, tags, model)
        return self.again(cache, *more)

    def again(self, cache, *more):
        arguments = ["--baseline", "pinned", "--candidate", "notes", "--runs", self.runs, "--cache", cache, "--key", os.path.join(self.runs, "key.json")]
        return support.quiet(gate.main, arguments + list(more))


class Passing(GateCase):
    def test_a_candidate_that_scores_the_same_passes(self):
        code, printed = self.gate({"pinned": [all_right(), all_right()], "notes": [all_right(), all_right()]})
        self.assertEqual(code, 0)
        self.assertIn("PASS", printed)
        self.assertIn("No turn changed.", printed)

    def test_the_report_gives_both_means_and_how_many_runs_each_side_had(self):
        code, printed = self.gate({"pinned": [all_right(q03=1)] * 3, "notes": [all_right()] * 3})
        self.assertEqual(code, 0)
        self.assertRegex(printed, r"baseline\s+pinned\s+3 runs\s+mean\s+95\.0%")
        self.assertRegex(printed, r"candidate\s+notes\s+3 runs\s+mean\s+100\.0%")

    def test_a_turn_that_got_better_is_listed_and_does_not_fail(self):
        code, printed = self.gate({"pinned": [all_right(q03=0)] * 2, "notes": [all_right()] * 2})
        self.assertEqual(code, 0)
        self.assertRegex(printed, r"q03\s+0 0\s+2 2")


class RightToWrong(GateCase):
    def test_a_turn_right_in_every_baseline_run_and_wrong_in_one_candidate_run_fails(self):
        code, printed = self.gate({"pinned": [all_right(), all_right()], "notes": [all_right(), all_right(q04=0)]}, "--margin", "100")
        self.assertEqual(code, 1)
        self.assertIn("FAIL", printed)
        self.assertIn("q04: right in every baseline run, wrong in 1 of 2 candidate runs", printed)
        self.assertRegex(printed, r"q04\s+2 2\s+2 0")

    def test_a_second_turn_of_a_conversation_is_named_as_such(self):
        pinned = {"m01": 2, "m01.2": 2}
        code, printed = self.gate({"pinned": [pinned, pinned], "notes": [pinned, {"m01": 2, "m01.2": 0}]}, "--margin", "100")
        self.assertEqual(code, 1)
        self.assertIn("m01.2: right in every baseline run", printed)

    def test_a_turn_the_baseline_did_not_get_right_every_time_may_be_wrong(self):
        code, _ = self.gate({"pinned": [all_right(), all_right(q04=1)], "notes": [all_right(q04=0), all_right(q04=0)]}, "--margin", "100")
        self.assertEqual(code, 0)

    def test_a_fall_from_right_to_partly_right_does_not_fire_this_rule(self):
        code, _ = self.gate({"pinned": [all_right(), all_right()], "notes": [all_right(q04=1), all_right(q04=1)]}, "--margin", "100")
        self.assertEqual(code, 0)


class NewFalseClaim(GateCase):
    def test_a_false_claim_in_one_candidate_run_where_the_baseline_had_none_fails(self):
        code, printed = self.gate({"pinned": [all_right(q05=1)] * 2, "notes": [all_right(q05=1), all_right(q05=(1, True))]}, "--margin", "100")
        self.assertEqual(code, 1)
        self.assertIn("q05: new false claim in 1 of 2 candidate runs", printed)

    def test_a_false_claim_the_baseline_also_made_in_any_run_does_not_fail(self):
        pinned = [all_right(q05=1), all_right(q05=(1, True))]
        notes = [all_right(q05=(1, True)), all_right(q05=(1, True))]
        code, _ = self.gate({"pinned": pinned, "notes": notes}, "--margin", "100")
        self.assertEqual(code, 0)

    def test_a_candidate_with_no_false_claims_passes(self):
        code, _ = self.gate({"pinned": [all_right(q05=(1, True))] * 2, "notes": [all_right(q05=1)] * 2})
        self.assertEqual(code, 0)


class Margin(GateCase):
    def test_a_mean_that_falls_by_more_than_the_margin_fails(self):
        # Two of twenty answers fall from 2 to 1: 100% to 95%.
        code, printed = self.gate({"pinned": [all_right()] * 2, "notes": [all_right(q01=1), all_right(q02=1)]})
        self.assertEqual(code, 1)
        self.assertIn("the mean score fell by 5.0 points (100.0% to 95.0%), more than the margin of 3.0", printed)

    def test_a_mean_that_falls_by_less_than_the_margin_passes(self):
        code, printed = self.gate({"pinned": [all_right()] * 2, "notes": [all_right(q01=1), all_right()]})
        self.assertEqual(code, 0)
        self.assertRegex(printed, r"q01\s+2 2\s+1 2")

    def test_a_mean_that_falls_by_exactly_the_margin_passes(self):
        code, _ = self.gate({"pinned": [all_right()] * 2, "notes": [all_right(q01=1), all_right(q02=1)]}, "--margin", "5")
        self.assertEqual(code, 0)

    def test_the_margin_can_be_made_stricter(self):
        code, _ = self.gate({"pinned": [all_right()] * 2, "notes": [all_right(q01=1), all_right()]}, "--margin", "1")
        self.assertEqual(code, 1)


class Refusals(GateCase):
    def test_different_numbers_of_runs_are_refused(self):
        code, printed = self.gate({"pinned": [all_right()] * 3, "notes": [all_right()] * 2})
        self.assertEqual(code, 2)
        self.assertIn("pinned has 3 runs and notes has 2", printed)

    def test_an_answer_with_no_grade_is_refused(self):
        code, printed = self.gate({"pinned": [all_right()] * 2, "notes": [all_right(), all_right(q07=None)]})
        self.assertEqual(code, 2)
        self.assertIn("1 answers have no grade yet", printed)

    def test_one_run_per_tag_is_refused(self):
        code, printed = self.gate({"pinned": [all_right()], "notes": [all_right()]})
        self.assertEqual(code, 2)
        self.assertIn("--allow-single", printed)

    def test_one_run_per_tag_is_compared_when_allowed(self):
        code, _ = self.gate({"pinned": [all_right()], "notes": [all_right()]}, "--allow-single")
        self.assertEqual(code, 0)

    def test_allowing_a_single_run_does_not_allow_different_numbers_of_runs(self):
        code, _ = self.gate({"pinned": [all_right()] * 2, "notes": [all_right()]}, "--allow-single")
        self.assertEqual(code, 2)

    def test_a_run_that_stopped_early_is_refused(self):
        short = {name: 2 for name in TEN[:4]}
        code, printed = self.gate({"pinned": [all_right()] * 2, "notes": [all_right(), short]})
        self.assertEqual(code, 2)
        self.assertIn("run 2 of notes does not cover the same questions", printed)

    def test_a_tag_with_no_answers_is_refused(self):
        code, printed = self.gate({"pinned": [all_right()] * 2, "other": [all_right()] * 2})
        self.assertEqual(code, 2)
        self.assertIn("no answers with the tag notes", printed)

    def test_the_same_tag_on_both_sides_is_refused(self):
        cache = support.graded_runs(self.runs, {"pinned": [all_right()] * 2})
        code, _ = self.again(cache, "--candidate", "pinned")
        self.assertEqual(code, 2)

    def test_a_refusal_is_not_a_pass_or_a_fail(self):
        _, printed = self.gate({"pinned": [all_right()], "notes": [all_right(q01=0)]})
        self.assertIn("REFUSED", printed)
        self.assertNotIn("PASS", printed)
        self.assertNotIn("FAIL", printed)


class Models(GateCase):
    def two_models(self, *more):
        """Both tags answered by two models; the candidate is only worse for 'small'."""
        pinned = [all_right()] * 2
        cache = support.graded(self.runs, {"gemma": {"pinned": pinned, "notes": pinned}, "small": {"pinned": pinned, "notes": [all_right(q01=0)] * 2}})
        return self.again(cache, *more)

    def test_two_models_under_the_tags_are_refused_until_one_is_named(self):
        code, printed = self.two_models()
        self.assertEqual(code, 2)
        self.assertIn("--model", printed)

    def test_the_named_model_alone_is_compared(self):
        self.assertEqual(self.two_models("--model", "gemma")[0], 0)
        self.assertEqual(self.two_models("--model", "small")[0], 1)


class WhatItWasGiven(GateCase):
    """Anything that stops the comparison is a refusal (2), never a fail (1)."""

    def worse(self):
        return support.graded_runs(self.runs, {"pinned": [all_right()] * 2, "notes": [all_right(q01=0)] * 2})

    def refused(self, cache, *more):
        code, printed = self.again(cache, *more)
        self.assertEqual(code, 2, printed)
        self.assertIn("REFUSED", printed)
        self.assertNotIn("Traceback", printed)
        return printed

    def test_missing_recorded_answers_are_refused(self):
        cache = self.worse()
        os.remove(os.path.join(self.runs, "results.jsonl"))
        self.assertIn("are not there", self.refused(cache))

    def test_answers_recorded_under_another_file_name_have_to_be_named(self):
        cache = self.worse()
        elsewhere = os.path.join(self.runs, "gate.jsonl")
        os.replace(os.path.join(self.runs, "results.jsonl"), elsewhere)
        self.refused(cache)
        self.assertEqual(self.again(cache, "--results", elsewhere)[0], 1)

    def test_grades_made_under_an_old_key_cannot_decide_when_the_answers_are_in_another_file(self):
        # The case a reviewer found: results under another name, the key edited, and no --results.
        cache = support.graded_runs(self.runs, {"pinned": [all_right()] * 2, "notes": [all_right()] * 2})
        elsewhere = os.path.join(self.runs, "gate.jsonl")
        os.replace(os.path.join(self.runs, "results.jsonl"), elsewhere)
        key_path = os.path.join(self.runs, "key.json")
        key = support.read_json(key_path)
        key[0]["turns"][0]["reference"] = "Changed after a patch."
        support.write_json(key_path, key)
        self.refused(cache)
        self.assertIn("Run packet.py again", self.refused(cache, "--results", elsewhere))

    def test_a_missing_mapping_is_refused(self):
        cache = self.worse()
        os.remove(os.path.join(self.runs, "mapping.json"))
        self.assertIn("Run packet.py first", self.refused(cache))

    def test_a_grades_file_that_is_not_json_is_refused(self):
        cache = self.worse()
        with open(os.path.join(self.runs, "grades-1.json"), "w", encoding="utf-8") as file:
            file.write("[{'aid': ")
        self.assertIn("is not valid JSON", self.refused(cache))

    def test_a_grades_file_that_is_not_a_list_is_refused(self):
        cache = self.worse()
        support.write_json(os.path.join(self.runs, "grades-1.json"), {"aid": "g0", "score": 2})
        self.assertIn("is not a list of grades", self.refused(cache))

    def test_a_recorded_question_that_is_not_in_the_key_is_refused(self):
        cache = self.worse()
        key_path = os.path.join(self.runs, "key.json")
        support.write_json(key_path, support.read_json(key_path)[1:])
        self.assertIn("which is not in the answer key", self.refused(cache))

    def test_a_key_that_cannot_be_read_is_refused(self):
        cache = self.worse()
        self.assertIn("the answer key", self.refused(cache, "--key", os.path.join(self.runs, "no-key.json")))
        with open(os.path.join(self.runs, "key.json"), "w", encoding="utf-8") as file:
            file.write("not json")
        self.assertIn("the answer key", self.refused(cache))

    def test_a_cache_that_is_not_json_is_refused(self):
        cache = self.worse()
        with open(cache, "w", encoding="utf-8") as file:
            file.write("{")
        self.assertIn("the grade cache", self.refused(cache))

    def test_a_cached_grade_that_is_not_usable_is_refused(self):
        for broken in ({"score": 5, "false_claim": False}, {"score": "2", "false_claim": False}, {"score": 2}, {"score": 2, "false_claim": True}, "2"):
            cache = support.graded_runs(self.runs, {"pinned": [all_right()] * 2, "notes": [all_right()] * 2})
            entries = support.read_json(cache)
            entries[sorted(entries)[0]] = broken
            support.write_json(cache, entries)
            self.assertIn("not a usable grade", self.refused(cache))

    def test_an_error_nobody_foresaw_is_refused_too(self):
        cache = self.worse()
        with mock.patch.object(gate, "compare", side_effect=ZeroDivisionError("boom")):
            self.assertIn("boom", self.refused(cache))

    def test_a_baseline_answer_that_is_an_error_is_refused(self):
        cache = self.worse()
        results = os.path.join(self.runs, "results.jsonl")
        records = grades.load_records(results)
        records[0]["turns"] = [{"answer": None, "error": "timeout"}]
        support.write_results(results, records)
        key = grades.load_key(os.path.join(self.runs, "key.json"))
        found = grades.rows(records, key)
        support.write_json(os.path.join(self.runs, "mapping.json"), grades.mapping_of(found))
        entries = support.read_json(cache)
        entries[found[0]["cache"]] = {"score": 0, "false_claim": False, "declined": False, "why": "no answer"}
        support.write_json(cache, entries)
        printed = self.refused(cache)
        self.assertIn("1 answers of the baseline pinned are errors such as a timeout", printed)

    def test_a_candidate_answer_that_is_an_error_counts_as_wrong(self):
        cache = self.worse()
        results = os.path.join(self.runs, "results.jsonl")
        records = grades.load_records(results)
        last = len(records) - 1
        records[last]["turns"] = [{"answer": None, "error": "timeout"}]
        support.write_results(results, records)
        found = grades.rows(records, grades.load_key(os.path.join(self.runs, "key.json")))
        support.write_json(os.path.join(self.runs, "mapping.json"), grades.mapping_of(found))
        entries = support.read_json(cache)
        entries[found[last]["cache"]] = {"score": 0, "false_claim": False, "declined": False, "why": "no answer"}
        support.write_json(cache, entries)
        self.assertEqual(self.again(cache)[0], 1)


class Subset(GateCase):
    def test_the_report_says_how_many_of_the_keys_turns_were_compared(self):
        _, printed = self.gate({"pinned": [all_right()] * 2, "notes": [all_right()] * 2})
        self.assertRegex(printed, r"turns\s+10 of 10 in the answer key\n")

    def test_a_run_over_part_of_the_key_is_marked_as_a_subset(self):
        cache = support.graded_runs(self.runs, {"pinned": [all_right()] * 2, "notes": [all_right()] * 2})
        key_path = os.path.join(self.runs, "key.json")
        support.write_json(key_path, support.read_json(key_path) + [{"id": "q99", "turns": [{"question": "extra"}]}])
        code, printed = self.again(cache)
        self.assertEqual(code, 0)
        self.assertRegex(printed, r"turns\s+10 of 11 in the answer key\s+\(a subset")


class FromRecordedAnswers(unittest.TestCase):
    """The whole path against the real answer key: record, packet, grade, gate."""

    def setUp(self):
        self.folder = tempfile.TemporaryDirectory()
        self.addCleanup(self.folder.cleanup)
        self.runs = self.folder.name
        self.results = os.path.join(self.runs, "results.jsonl")
        self.cache = os.path.join(self.runs, "grade-cache.json")
        self.key = grades.load_key()
        self.right = "It stops the ghost from starting a hunt when the ghost is in range."
        self.wrong = "It ends a hunt that is already under way."

    def record_and_grade(self, candidate_answers):
        records = [support.record("pinned", run, "q01", [self.right]) for run in (1, 2)]
        records += [support.record("notes", run, "q01", [answer]) for run, answer in enumerate(candidate_answers, start=1)]
        support.write_results(self.results, records)
        mapping, items = packet.build(records, self.key, grades.load_cache(self.cache))
        support.write_json(os.path.join(self.runs, "mapping.json"), mapping)
        marks = []
        for item in items:
            for answer in item["answers"]:
                good = answer["answer"] == self.right
                marks.append({"aid": answer["aid"], "score": 2 if good else 0, "false_claim": not good, "declined": False, "why": ""})
        support.write_json(os.path.join(self.runs, "grades-1.json"), marks)
        return len(marks)

    def gate(self, *more):
        return support.quiet(gate.main, ["--baseline", "pinned", "--candidate", "notes", "--runs", self.runs, "--cache", self.cache] + list(more))

    def test_the_same_answers_pass_after_one_grade(self):
        self.assertEqual(self.record_and_grade([self.right, self.right]), 1)
        self.assertEqual(self.gate()[0], 0)

    def test_a_planted_wrong_answer_fails(self):
        self.record_and_grade([self.right, self.wrong])
        code, printed = self.gate()
        self.assertEqual(code, 1)
        self.assertIn("q01: right in every baseline run", printed)
        self.assertIn("q01: new false claim", printed)

    def test_a_second_candidate_only_sends_its_new_answers_to_the_grader(self):
        self.record_and_grade([self.right, self.right])
        self.gate()
        self.assertEqual(self.record_and_grade([self.right, self.wrong]), 1)

    def test_answers_recorded_after_the_packet_was_made_are_refused(self):
        self.record_and_grade([self.right, self.right])
        with open(self.results, "a", encoding="utf-8") as file:
            file.write(__import__("json").dumps(support.record("notes", 3, "q01", [self.wrong])) + "\n")
        code, printed = self.gate()
        self.assertEqual(code, 2)
        self.assertIn("Run packet.py again", printed)

    def test_a_changed_key_entry_makes_the_old_grades_miss(self):
        self.record_and_grade([self.right, self.right])
        self.assertEqual(self.gate()[0], 0)
        changed = os.path.join(self.runs, "key.json")
        entries = [{"id": qid, "turns": turns} for qid, turns in self.key.items()]
        entries[0]["turns"] = [dict(entries[0]["turns"][0], reference="A new reference after a patch.")]
        self.assertEqual(entries[0]["id"], "q01")
        support.write_json(changed, entries)
        # The old mapping is refused, so the old grades cannot be used by mistake.
        self.assertEqual(self.gate("--key", changed)[0], 2)
        # A mapping made with the new key finds no grade in the cache.
        mapping, items = packet.build(grades.load_records(self.results), grades.load_key(changed), grades.load_cache(self.cache))
        support.write_json(os.path.join(self.runs, "mapping.json"), mapping)
        self.assertFalse(os.path.exists(os.path.join(self.runs, "grades-1.json")))
        self.assertEqual(len(items[0]["answers"]), 1)
        code, printed = self.gate("--key", changed)
        self.assertEqual(code, 2)
        self.assertIn("have no grade yet", printed)

    def test_the_command_exits_with_the_gate_result(self):
        self.record_and_grade([self.right, self.wrong])
        command = [sys.executable, os.path.join(support.BENCH, "gate.py"), "--baseline", "pinned", "--candidate", "notes", "--runs", self.runs, "--cache", self.cache]
        self.assertEqual(subprocess.run(command, capture_output=True).returncode, 1)
        self.assertEqual(subprocess.run(command + ["--candidate", "nobody"], capture_output=True).returncode, 2)
        self.record_and_grade([self.right, self.right])
        self.assertEqual(subprocess.run(command, capture_output=True).returncode, 0)


if __name__ == "__main__":
    unittest.main()
