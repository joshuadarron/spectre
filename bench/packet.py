"""Turns recorded answers into a packet for blind grading.

    python bench/packet.py            # reads bench/runs/results.jsonl
    python bench/packet.py --parts 2  # split between two graders

Writes runs/packet-N.json (what a grader sees: the answer key and shuffled,
unlabelled answers) and runs/mapping.json (which run, tag and model each answer
came from, and the cache key of its grade; the grader never sees it).

An answer goes into the packet once, however many runs gave it, and not at
all when the grade cache (see grades.py) already holds its grade.

Grades files still in runs/ are folded into the cache first and moved to
runs/folded/, so the new packet never asks for a grade that was already given.
"""
import argparse
import glob
import json
import os
import random
import sys

import grades

HERE = os.path.dirname(os.path.abspath(__file__))


def build(records, key, cache, seed=1):
    """Returns (mapping, packet items). Every answer is in the mapping; only
    answers that still need a grade are in the items, each of them once."""
    found = grades.rows(records, key)
    items = {}
    seen = {}
    for row in found:
        if row["cache"] in cache:
            continue
        aid = grades.aid_of(row["cache"])
        if aid in seen:
            if seen[aid] != row["cache"]:
                sys.exit("two different answers share the id %s; raise AID_LENGTH in grades.py" % aid)
            continue
        seen[aid] = row["cache"]
        turn = row["turn"]
        item = items.setdefault(
            (row["id"], turn),
            {
                "qid": row["id"],
                "turn": turn,
                "earlier_player_message": key[row["id"]][turn - 1]["question"] if turn else None,
                "key": key[row["id"]][turn],
                "answers": [],
            },
        )
        item["answers"].append({"aid": aid, "answer": row["answer"]})
    rng = random.Random(seed)
    ordered = [items[place] for place in sorted(items)]
    for item in ordered:
        # Sorted first, so the order does not tell which run was recorded first.
        item["answers"].sort(key=lambda answer: answer["aid"])
        rng.shuffle(item["answers"])
    return grades.mapping_of(found), ordered


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--results", default=os.path.join(HERE, "runs", "results.jsonl"))
    parser.add_argument("--cache", default=grades.DEFAULT_CACHE, help="the grade cache; answers graded there are left out")
    parser.add_argument("--key", default=os.path.join(HERE, "key.json"))
    parser.add_argument("--parts", type=int, default=1)
    parser.add_argument("--seed", type=int, default=1)
    args = parser.parse_args()
    runs = os.path.dirname(os.path.abspath(args.results))

    try:
        records, key = grades.load_records(args.results), grades.load_key(args.key)
        # Grades already written are kept before the mapping they belong to is replaced.
        cache = grades.fold(runs, args.cache, keys=[row["cache"] for row in grades.rows(records, key)])
        mapping, ordered = build(records, key, cache, args.seed)
    except grades.Problem as problem:
        sys.exit(str(problem))

    with open(os.path.join(runs, "mapping.json"), "w", encoding="utf-8", newline="\n") as file:
        json.dump(mapping, file, ensure_ascii=False, indent=1)
    # Packets from an earlier call would ask for grades nobody needs any more.
    for old in glob.glob(os.path.join(runs, "packet-*.json")):
        os.remove(old)
    size = -(-len(ordered) // args.parts)
    for part in range(args.parts if ordered else 0):
        path = os.path.join(runs, "packet-%d.json" % (part + 1))
        with open(path, "w", encoding="utf-8", newline="\n") as file:
            json.dump(ordered[part * size : (part + 1) * size], file, ensure_ascii=False, indent=1)
        print(path)
    to_grade = sum(len(item["answers"]) for item in ordered)
    print("%d answers recorded, %d to grade (the rest are repeats or already in the grade cache)" % (len(mapping), to_grade))


if __name__ == "__main__":
    main()
