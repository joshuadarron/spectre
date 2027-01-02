"""Shared by the benchmark's tests: fake runs in temp folders, no tool, no model."""
import contextlib
import io
import json
import os
import sys

BENCH = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
if BENCH not in sys.path:
    sys.path.insert(0, BENCH)

import grades  # noqa: E402

# A small answer key: two single questions and one follow-up conversation.
KEY = {
    "q01": [{"question": "what does the crucifix do?", "reference": "It prevents a hunt from starting."}],
    "q02": [{"question": "is the mimic fast?", "reference": "Only when it copies a fast ghost."}],
    "m01": [
        {"question": "how do I use salt?", "reference": "Put it where the ghost walks."},
        {"question": "it stepped in it, now what?", "reference": "Look for footprints with the UV light."},
    ],
}


def record(tag, run, qid, answers, model="gemma"):
    """A line of results.jsonl. `answers` has one text per turn; None is a turn that failed."""
    return {
        "tag": tag,
        "model": model,
        "run": run,
        "id": qid,
        "turns": [{"answer": answer, "error": None if answer else "timeout"} for answer in answers],
    }


def write_json(path, value):
    with open(path, "w", encoding="utf-8", newline="\n") as file:
        json.dump(value, file)


def write_results(path, records):
    with open(path, "w", encoding="utf-8", newline="\n") as file:
        for entry in records:
            file.write(json.dumps(entry) + "\n")


def read_json(path):
    with open(path, encoding="utf-8") as file:
        return json.load(file)


def graded_runs(folder, tags, model="gemma"):
    """Writes what the gate reads for already graded runs of one model. See `graded`."""
    return graded(folder, {model: tags})


def graded(folder, models):
    """Writes results.jsonl, key.json, mapping.json and a grade cache for
    already graded runs, and returns the cache path.

    `models` is {model: {tag: [run, run, ...]}}, each run {turn name: grade},
    where a grade is a score, a (score, has a false claim) pair, or None for
    an answer nobody graded. 'm01.2' names the second turn of m01.
    """
    names = sorted({name for tags in models.values() for runs in tags.values() for run in runs for name in run})
    key = {}
    for name in names:
        key.setdefault(name.partition(".")[0], []).append({"question": name})
    records = []
    marks = {}
    for model, tags in models.items():
        for tag, runs in tags.items():
            for number, run in enumerate(runs, start=1):
                for qid in sorted({name.partition(".")[0] for name in run}):
                    answers = []
                    for entry in key[qid]:
                        grade = run[entry["question"]]
                        score, false = grade if isinstance(grade, tuple) else (grade, False)
                        answers.append("answer scored %s, false claim %s" % (score, false))
                        if score is not None:
                            marks[grades.cache_key(entry, answers[-1])] = {"score": score, "false_claim": false, "declined": False, "why": ""}
                    records.append(record(tag, number, qid, answers, model))
    write_results(os.path.join(folder, "results.jsonl"), records)
    write_json(os.path.join(folder, "key.json"), [{"id": qid, "turns": turns} for qid, turns in key.items()])
    write_json(os.path.join(folder, "mapping.json"), grades.mapping_of(grades.rows(records, key)))
    cache_path = os.path.join(folder, "grade-cache.json")
    write_json(cache_path, marks)
    return cache_path


def quiet(call, *args, **kwargs):
    """Runs `call` and returns (what it returned, what it printed)."""
    printed = io.StringIO()
    with contextlib.redirect_stdout(printed):
        returned = call(*args, **kwargs)
    return returned, printed.getvalue()
