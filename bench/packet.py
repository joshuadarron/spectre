"""Turns recorded answers into a packet for blind grading.

    python bench/packet.py            # reads bench/runs/results.jsonl
    python bench/packet.py --parts 2  # split between two graders

Writes runs/packet-N.json (what a grader sees: the answer key and shuffled,
unlabelled answers) and runs/mapping.json (which run and model each answer
came from; the grader never sees it).
"""
import argparse
import json
import os
import random

HERE = os.path.dirname(os.path.abspath(__file__))


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--results", default=os.path.join(HERE, "runs", "results.jsonl"))
    parser.add_argument("--parts", type=int, default=1)
    parser.add_argument("--seed", type=int, default=1)
    args = parser.parse_args()
    runs = os.path.dirname(os.path.abspath(args.results))

    with open(os.path.join(HERE, "key.json"), encoding="utf-8") as file:
        key = {entry["id"]: entry["turns"] for entry in json.load(file)}
    with open(args.results, encoding="utf-8") as file:
        records = [json.loads(line) for line in file if line.strip()]

    rng = random.Random(args.seed)
    mapping = {}
    items = {}
    for record in records:
        for turn, expected in enumerate(key[record["id"]]):
            given = record["turns"][turn] if turn < len(record["turns"]) else {}
            aid = "a%04d" % len(mapping)
            mapping[aid] = {"tag": record.get("tag", ""), "model": record["model"], "id": record["id"], "turn": turn}
            item = items.setdefault(
                (record["id"], turn),
                {
                    "qid": record["id"],
                    "turn": turn,
                    "earlier_player_message": key[record["id"]][turn - 1]["question"] if turn else None,
                    "key": expected,
                    "answers": [],
                },
            )
            item["answers"].append({"aid": aid, "answer": given.get("answer") or "(no answer: %s)" % (given.get("error") or record.get("error") or "nothing was returned")})
    ordered = [items[k] for k in sorted(items)]
    for item in ordered:
        rng.shuffle(item["answers"])

    with open(os.path.join(runs, "mapping.json"), "w", encoding="utf-8") as file:
        json.dump(mapping, file, ensure_ascii=False, indent=1)
    size = -(-len(ordered) // args.parts)
    for part in range(args.parts):
        path = os.path.join(runs, "packet-%d.json" % (part + 1))
        with open(path, "w", encoding="utf-8") as file:
            json.dump(ordered[part * size : (part + 1) * size], file, ensure_ascii=False, indent=1)
        print(path)
    print(len(mapping), "answers to grade")


if __name__ == "__main__":
    main()
