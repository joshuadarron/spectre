"""Adds up the grades per run tag and model.

    python bench/score.py
    python bench/score.py --at-least 82   # exits 1 when any tag's mean is lower

Reads runs/mapping.json and the grade cache. Every runs/grades-*.json (a list
of {"aid", "score", "false_claim", "declined", "why"}; see GRADING.md) is
folded into the cache first. A tag that was asked several times (run.py
--repeat) is added up over all its runs. To compare two tags, use gate.py.
"""
import argparse
import os
import sys

import grades

HERE = os.path.dirname(os.path.abspath(__file__))


def turn_name(where):
    return where["id"] if where["turn"] == 0 else "%s.%d" % (where["id"], where["turn"] + 1)


def counted(names):
    """'q05, q07 x2': each turn once, with how many runs it happened in."""
    return ", ".join(name if names.count(name) == 1 else "%s x%d" % (name, names.count(name)) for name in sorted(set(names)))


def main(argv=None):
    """Exits 2 when the grades cannot be added up, 1 when --at-least is not reached."""
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--runs", default=os.path.join(HERE, "runs"))
    parser.add_argument("--results", help="the recorded answers; default results.jsonl in --runs")
    parser.add_argument("--key", default=os.path.join(HERE, "key.json"))
    parser.add_argument("--cache", default=grades.DEFAULT_CACHE)
    parser.add_argument("--at-least", type=float, help="the mean score in percent every tag and model has to reach, over all its runs")
    args = parser.parse_args(argv)

    try:
        mapping = grades.load_mapping(args.runs)
        grades.current(mapping, args.results or os.path.join(args.runs, "results.jsonl"), args.key)
        cache = grades.fold(args.runs, args.cache)
        graded = {aid: grades.grade_of(cache, where["cache"]) for aid, where in mapping.items()}
        missing = [aid for aid in mapping if graded[aid] is None]
        if missing:
            raise grades.Problem("%d answers have no grade yet, for example %s (%s in the packet)" % (len(missing), missing[0], grades.aid_of(mapping[missing[0]]["cache"])))
    except grades.Problem as problem:
        print(problem, file=sys.stderr)
        sys.exit(2)

    totals = {}
    for aid, where in mapping.items():
        grade = graded[aid]
        total = totals.setdefault((where["tag"], where["model"]), {"n": 0, "points": 0, "runs": set(), "wrong": [], "false": []})
        total["n"] += 1
        total["points"] += grade["score"]
        total["runs"].add(where["run"])
        if grade["score"] == 0:
            total["wrong"].append(turn_name(where))
        if grade.get("false_claim"):
            total["false"].append(turn_name(where))

    print("%-12s %-22s %4s %6s %6s %6s" % ("run", "model", "runs", "score", "wrong", "false"))
    lowest = 100.0
    for (tag, model), total in sorted(totals.items()):
        percent = 100.0 * total["points"] / (2 * total["n"])
        lowest = min(lowest, percent)
        print("%-12s %-22s %4d %5.1f%% %6d %6d" % (tag, model, len(total["runs"]), percent, len(total["wrong"]), len(total["false"])))
        if total["wrong"]:
            print("    wrong:", counted(total["wrong"]))
        if total["false"]:
            print("    false claims:", counted(total["false"]))
    if args.at_least is not None and lowest < args.at_least:
        sys.exit("a tag scored %.1f%%, below the %.1f%% it has to reach" % (lowest, args.at_least))


if __name__ == "__main__":
    main()
