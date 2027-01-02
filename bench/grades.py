"""Keeps grades, so an answer that was graded once is not sent to a grader again.

    python bench/grades.py            # folds runs/grades-*.json into the cache
    python bench/grades.py --cache path/to/grade-cache.json

GRADING.md requires the same answer to get the same grade. So a grade belongs
to the pair (answer key entry, answer text), not to one run: it is stored under
the sha256 of both. Changing a question's key entry changes the hash, and the
old grades for that question are no longer found.

packet.py, score.py and gate.py share the functions here.
"""
import argparse
import glob
import hashlib
import json
import os

HERE = os.path.dirname(os.path.abspath(__file__))
DEFAULT_CACHE = os.path.join(HERE, "runs", "grade-cache.json")

# How many characters of the hash a grader sees as the answer's id.
AID_LENGTH = 12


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


def answer_text(record, turn):
    """What the grader is shown for one turn of one recorded question."""
    given = record["turns"][turn] if turn < len(record.get("turns") or []) else {}
    return given.get("answer") or "(no answer: %s)" % (given.get("error") or record.get("error") or "nothing was returned")


def load_key(path=None):
    with open(path or os.path.join(HERE, "key.json"), encoding="utf-8") as file:
        return {entry["id"]: entry["turns"] for entry in json.load(file)}


def load_records(path):
    with open(path, encoding="utf-8") as file:
        return [json.loads(line) for line in file if line.strip()]


def rows(records, key):
    """One row per graded turn of every record, in the order they were recorded."""
    found = []
    for record in records:
        for turn, expected in enumerate(key[record["id"]]):
            answer = answer_text(record, turn)
            found.append(
                {
                    "tag": record.get("tag", ""),
                    "model": record["model"],
                    "run": record.get("run", 1),
                    "id": record["id"],
                    "turn": turn,
                    "cache": cache_key(expected, answer),
                    "answer": answer,
                }
            )
    return found


def mapping_of(found):
    """What mapping.json holds: where every answer came from and its cache key."""
    return {"a%04d" % number: {name: row[name] for name in ("tag", "model", "run", "id", "turn", "cache")} for number, row in enumerate(found)}


def load_mapping(runs):
    path = os.path.join(runs, "mapping.json")
    with open(path, encoding="utf-8") as file:
        mapping = json.load(file)
    for aid, where in mapping.items():
        if "cache" not in where:
            raise ValueError("%s was written by an older packet.py (answer %s has no cache key). Run packet.py again." % (path, aid))
    return mapping


def stale(mapping, results, key_path=None):
    """True when mapping.json no longer matches the recorded answers or the
    answer key. Without this check a changed key entry would still find its
    old grades through the old mapping. Nothing is checked when the results
    file is not there."""
    if not os.path.exists(results):
        return False
    return mapping_of(rows(load_records(results), load_key(key_path))) != mapping


STALE = "mapping.json does not match %s and the answer key any more. Run packet.py again and grade what it asks for."


def load_cache(path):
    if not os.path.exists(path):
        return {}
    with open(path, encoding="utf-8") as file:
        return json.load(file)


def save_cache(path, cache):
    os.makedirs(os.path.dirname(os.path.abspath(path)), exist_ok=True)
    partial = path + ".part"
    with open(partial, "w", encoding="utf-8", newline="\n") as file:
        json.dump(cache, file, ensure_ascii=False, indent=1, sort_keys=True)
    os.replace(partial, path)


def usable(grade):
    """A grade counts only when it is complete. Anything else is left out, and
    the answer stays ungraded, which score.py and gate.py refuse to work with."""
    return (
        isinstance(grade, dict)
        and type(grade.get("score")) is int
        and grade["score"] in (0, 1, 2)
        and isinstance(grade.get("false_claim"), bool)
    )


def fold(runs, cache_path, say=print):
    """Adds every grade in runs/grades-*.json to the cache file and returns the cache.

    A grader's `aid` is the start of a cache key; mapping.json gives the whole
    key. Grades for answers that are not in mapping.json are left out. A grade
    that differs from the cached one replaces it, so a grade can be corrected
    by editing the grades file.
    """
    cache = load_cache(cache_path)
    mapping = load_mapping(runs)
    whole = {aid_of(where["cache"]): where["cache"] for where in mapping.values()}
    added = changed = unknown = unusable = 0
    for path in sorted(glob.glob(os.path.join(runs, "grades-*.json"))):
        with open(path, encoding="utf-8") as file:
            listed = json.load(file)
        for grade in listed:
            key = whole.get(grade.get("aid")) if isinstance(grade, dict) else None
            if not usable(grade):
                unusable += 1
                continue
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
    if added or changed or unknown or unusable:
        say("grades: %d new, %d changed, %d for answers not in this mapping, %d unusable" % (added, changed, unknown, unusable))
    return cache


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--runs", default=os.path.join(HERE, "runs"))
    parser.add_argument("--cache", default=DEFAULT_CACHE)
    args = parser.parse_args()
    cache = fold(args.runs, args.cache)
    mapping = load_mapping(args.runs)
    missing = sum(1 for where in mapping.values() if where["cache"] not in cache)
    print("%d grades in %s; %d of %d answers in the mapping have no grade" % (len(cache), args.cache, missing, len(mapping)))


if __name__ == "__main__":
    main()
