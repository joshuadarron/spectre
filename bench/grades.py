"""Keeps grades, so an answer that was graded once is not sent to a grader again.

    python bench/grades.py            # folds runs/grades-*.json into the cache
    python bench/grades.py --cache path/to/grade-cache.json

GRADING.md requires the same answer to get the same grade. So a grade belongs
to the pair (answer key entry, answer text), not to one run: it is stored under
the sha256 of both. Changing a question's key entry changes the hash, and the
old grades for that question are no longer found.

A grades file is folded once. After that it is moved to runs/folded/, so it
cannot find its way into a cache it was not graded for (a new cache started
after a change of grader, for example).

packet.py, score.py and gate.py share the functions here.
"""
import argparse
import glob
import hashlib
import json
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
DEFAULT_CACHE = os.path.join(HERE, "runs", "grade-cache.json")

# How many characters of the hash a grader sees as the answer's id.
AID_LENGTH = 12


class Problem(Exception):
    """Something the benchmark was given cannot be used. The message says what, in plain words."""


def collapse(text):
    """The answer with every run of whitespace turned into one space."""
    return " ".join((text or "").split())


def cache_key(key_entry, answer):
    """The hash a grade is stored under.

    Both parts are written as one JSON list, so no answer text can be made
    to look like part of a key entry.
    """
    entry = json.dumps(key_entry, sort_keys=True, ensure_ascii=False, separators=(",", ":"))
    whole = json.dumps([entry, collapse(answer)], ensure_ascii=False)
    return hashlib.sha256(whole.encode("utf-8")).hexdigest()


def aid_of(key):
    """The id a grader sees for an answer. It comes from the hash, not from a
    counter, so a grades file left over from an earlier packet can never be
    read as grades for different answers."""
    return "g" + key[:AID_LENGTH]


def read_json(path, what):
    """The JSON in `path`, or a Problem that names the file and what it is."""
    try:
        with open(path, encoding="utf-8") as file:
            return json.load(file)
    except OSError as error:
        raise Problem("%s (%s) cannot be read: %s" % (what, path, error.strerror or error))
    except ValueError as error:
        raise Problem("%s (%s) is not valid JSON: %s" % (what, path, error))


def answer_text(record, turn):
    """(what the grader is shown for one turn of one recorded question, whether the turn failed)"""
    given = record["turns"][turn] if turn < len(record.get("turns") or []) else {}
    if given.get("answer"):
        return given["answer"], False
    return "(no answer: %s)" % (given.get("error") or record.get("error") or "nothing was returned"), True


def load_key(path=None):
    path = path or os.path.join(HERE, "key.json")
    listed = read_json(path, "the answer key")
    try:
        key = {entry["id"]: entry["turns"] for entry in listed}
        if not all(isinstance(turns, list) and all(isinstance(turn, dict) for turn in turns) for turns in key.values()):
            raise TypeError
    except (TypeError, KeyError):
        raise Problem("the answer key (%s) is not a list of questions with an id and turns" % path)
    return key


def load_records(path):
    """The recorded answers. They have to be there: without them nothing can
    tell whether mapping.json and its grades still belong to the answer key."""
    if not os.path.exists(path):
        raise Problem("the recorded answers (%s) are not there. Name the file run.py wrote with --results." % path)
    try:
        with open(path, encoding="utf-8") as file:
            return [json.loads(line) for line in file if line.strip()]
    except OSError as error:
        raise Problem("the recorded answers (%s) cannot be read: %s" % (path, error.strerror or error))
    except ValueError as error:
        raise Problem("the recorded answers (%s) hold a line that is not valid JSON: %s" % (path, error))


def rows(records, key):
    """One row per graded turn of every record, in the order they were recorded."""
    found = []
    for number, record in enumerate(records, start=1):
        try:
            qid = record["id"]
            model = record["model"]
            if qid in key:
                texts = [answer_text(record, turn) for turn in range(len(key[qid]))]
        except (TypeError, KeyError, AttributeError, IndexError):
            raise Problem("recorded answer number %d is not a record written by run.py" % number)
        if qid not in key:
            raise Problem("recorded answer number %d is for the question %s, which is not in the answer key" % (number, qid))
        for turn, (answer, failed) in enumerate(texts):
            found.append(
                {
                    "tag": record.get("tag", ""),
                    "model": model,
                    "run": record.get("run", 1),
                    "id": qid,
                    "turn": turn,
                    "cache": cache_key(key[qid][turn], answer),
                    "answer": answer,
                    "failed": failed,
                }
            )
    return found


def mapping_of(found):
    """What mapping.json holds: where every answer came from and its cache key."""
    return {"a%04d" % number: {name: row[name] for name in ("tag", "model", "run", "id", "turn", "cache")} for number, row in enumerate(found)}


def load_mapping(runs):
    path = os.path.join(runs, "mapping.json")
    if not os.path.exists(path):
        raise Problem("%s is not there. Run packet.py first." % path)
    mapping = read_json(path, "the mapping")
    if not isinstance(mapping, dict) or not all(isinstance(where, dict) for where in mapping.values()):
        raise Problem("the mapping (%s) was not written by packet.py. Run packet.py again." % path)
    for aid, where in mapping.items():
        if any(name not in where for name in ("tag", "model", "run", "id", "turn", "cache")):
            raise Problem("%s was written by an older packet.py (answer %s has no run or cache key). Run packet.py again." % (path, aid))
    return mapping


def current(mapping, results, key_path=None):
    """The rows behind `mapping`, rebuilt from the recorded answers and the answer key.

    Raises a Problem when they no longer give this mapping. Without this a
    changed key entry would still find its old grades through the old
    mapping, and answers recorded after the packet would be left out without
    a word. The results file has to be there: a check that is skipped when
    the file is missing is no check.
    """
    found = rows(load_records(results), load_key(key_path))
    if mapping_of(found) != mapping:
        raise Problem("mapping.json does not match %s and the answer key any more. Run packet.py again and grade what it asks for." % results)
    return found


def load_cache(path):
    if not os.path.exists(path):
        return {}
    cache = read_json(path, "the grade cache")
    if not isinstance(cache, dict):
        raise Problem("the grade cache (%s) is not a cache written by grades.py" % path)
    return cache


def save_cache(path, cache):
    os.makedirs(os.path.dirname(os.path.abspath(path)), exist_ok=True)
    partial = path + ".part"
    with open(partial, "w", encoding="utf-8", newline="\n") as file:
        json.dump(cache, file, ensure_ascii=False, indent=1, sort_keys=True)
    os.replace(partial, path)


def usable(grade):
    """A grade counts only when it is complete and allowed by GRADING.md (a
    false claim caps the score at 1). Anything else is left out, and the
    answer stays ungraded, which score.py and gate.py refuse to work with."""
    return (
        isinstance(grade, dict)
        and type(grade.get("score")) is int
        and grade["score"] in (0, 1, 2)
        and isinstance(grade.get("false_claim"), bool)
        and not (grade["score"] == 2 and grade["false_claim"])
    )


def grade_of(cache, key):
    """The cached grade for a cache key, or None. The cache is a file anyone
    can edit, so an entry is checked each time it is read."""
    grade = cache.get(key)
    if grade is not None and not usable(grade):
        raise Problem("the grade cache holds an entry that is not a usable grade (%s). Remove that entry and grade the answer again." % key[:AID_LENGTH])
    return grade


def set_aside(path):
    """Moves a folded grades file to runs/folded/, under a name not yet taken."""
    folder = os.path.join(os.path.dirname(path), "folded")
    os.makedirs(folder, exist_ok=True)
    name, ending = os.path.splitext(os.path.basename(path))
    target = os.path.join(folder, name + ending)
    number = 1
    while os.path.exists(target):
        number += 1
        target = os.path.join(folder, "%s.%d%s" % (name, number, ending))
    os.replace(path, target)


def fold(runs, cache_path, say=print, keys=None):
    """Adds every grade in runs/grades-*.json to the cache file and returns the cache.

    A grader's `aid` is the start of a cache key; mapping.json gives the whole
    key (`keys` adds more whole keys to look among). Grades for answers that
    are not known are left out. A grade that differs from the cached one
    replaces it, so a grade can be corrected with a new grades file.

    Each grades file is then moved to runs/folded/. It is folded once, into
    the cache in use at the time, and never into a later one.
    """
    cache = load_cache(cache_path)
    paths = sorted(glob.glob(os.path.join(runs, "grades-*.json")))
    if not paths:
        return cache
    known = set(keys or [])
    try:
        known.update(where["cache"] for where in load_mapping(runs).values())
    except Problem:
        # With `keys` the caller is about to write a new mapping, so an old one that cannot be read does not matter.
        if keys is None:
            raise
    whole = {aid_of(key): key for key in known}
    added = changed = unknown = unusable = 0
    for path in paths:
        listed = read_json(path, "the grades file")
        if not isinstance(listed, list):
            raise Problem("the grades file (%s) is not a list of grades. See GRADING.md." % path)
        for grade in listed:
            if not usable(grade):
                unusable += 1
                continue
            key = whole.get(grade.get("aid"))
            if key is None:
                unknown += 1
                continue
            kept = {
                "score": grade["score"],
                "false_claim": grade["false_claim"],
                "declined": bool(grade.get("declined")),
                "why": grade.get("why", ""),
            }
            if key not in cache:
                added += 1
            elif cache[key] != kept:
                changed += 1
            cache[key] = kept
    if added or changed:
        save_cache(cache_path, cache)
    for path in paths:
        set_aside(path)
    say("grades: %d new, %d changed, %d for answers not in this mapping, %d unusable; %d files moved to %s" % (added, changed, unknown, unusable, len(paths), os.path.join(runs, "folded")))
    return cache


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--runs", default=os.path.join(HERE, "runs"))
    parser.add_argument("--cache", default=DEFAULT_CACHE)
    args = parser.parse_args()
    try:
        mapping = load_mapping(args.runs)
        cache = fold(args.runs, args.cache)
    except Problem as problem:
        sys.exit(str(problem))
    missing = sum(1 for where in mapping.values() if where["cache"] not in cache)
    print("%d grades in %s; %d of %d answers in the mapping have no grade" % (len(cache), args.cache, missing, len(mapping)))


if __name__ == "__main__":
    main()
