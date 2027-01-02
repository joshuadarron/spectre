"""Adds up the grades per run and model.

    python bench/score.py
    python bench/score.py --at-least 82   # exits 1 when any run scores lower

Reads runs/mapping.json and every runs/grades-*.json (a list of
{"aid", "score", "false_claim", "declined", "why"}; see GRADING.md).
"""
import argparse
import glob
import json
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--runs", default=os.path.join(HERE, "runs"))
    parser.add_argument("--at-least", type=float, help="the score in percent every run has to reach")
    args = parser.parse_args()

    with open(os.path.join(args.runs, "mapping.json"), encoding="utf-8") as file:
        mapping = json.load(file)
    grades = {}
    for path in sorted(glob.glob(os.path.join(args.runs, "grades-*.json"))):
        with open(path, encoding="utf-8") as file:
            for grade in json.load(file):
                grades[grade["aid"]] = grade
    missing = [aid for aid in mapping if aid not in grades]
    if missing:
        sys.exit("%d answers have no grade yet, for example %s" % (len(missing), missing[0]))

    totals = {}
    for aid, where in mapping.items():
        grade = grades[aid]
        total = totals.setdefault((where["tag"], where["model"]), {"n": 0, "points": 0, "wrong": [], "false": []})
        total["n"] += 1
        total["points"] += grade["score"]
        name = where["id"] if where["turn"] == 0 else "%s.%d" % (where["id"], where["turn"] + 1)
        if grade["score"] == 0:
            total["wrong"].append(name)
        if grade.get("false_claim"):
            total["false"].append(name)

    print("%-12s %-22s %6s %6s %6s" % ("run", "model", "score", "wrong", "false"))
    lowest = 100.0
    for (tag, model), total in sorted(totals.items()):
        percent = 100.0 * total["points"] / (2 * total["n"])
        lowest = min(lowest, percent)
        print("%-12s %-22s %5.1f%% %6d %6d" % (tag, model, percent, len(total["wrong"]), len(total["false"])))
        if total["wrong"]:
            print("    wrong:", ", ".join(total["wrong"]))
        if total["false"]:
            print("    false claims:", ", ".join(total["false"]))
    if args.at_least is not None and lowest < args.at_least:
        sys.exit("a run scored %.1f%%, below the %.1f%% it has to reach" % (lowest, args.at_least))


if __name__ == "__main__":
    main()
