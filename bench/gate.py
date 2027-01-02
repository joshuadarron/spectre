"""Decides whether a candidate knowledge base may replace a pinned baseline.

    python bench/gate.py --baseline pinned --candidate notes
    python bench/gate.py --baseline pinned --candidate notes --model gemma4:e4b --margin 3.0

Both tags are asked the same questions the same number of times (run.py
--repeat) and graded through the same cache. The comparison is made turn by
turn across those runs. The gate fails (exit 1) when any of these is true:

  a. a turn the baseline got fully right (2) in every run is wrong (0) in any
     candidate run;
  b. a turn with no false claim in any baseline run has one in any candidate
     run;
  c. the candidate's mean score is more than the margin (in percentage points)
     below the baseline's.

It refuses to decide (exit 2) when the comparison would not be fair: the tags
have different numbers of runs, a run is incomplete, an answer has no usable
grade, a baseline answer is an error such as a timeout, the recorded answers
are missing, mapping.json is older than the results or the answer key, a file
cannot be read, or there are fewer than two runs per tag (--allow-single
lifts only that last one). Exit 1 always means the candidate was compared and
failed; anything that stops the comparison is exit 2.

A candidate that fails is not to be asked again until it passes: with enough
tries, noise alone gets a bad knowledge base through.
"""
import argparse
import os
import sys

import grades

HERE = os.path.dirname(os.path.abspath(__file__))


class Refused(grades.Problem):
    """The gate cannot make a fair comparison from what it was given."""


def turn_name(place):
    qid, turn = place
    return qid if turn == 0 else "%s.%d" % (qid, turn + 1)


def pick_model(mapping, tags, wanted):
    """The one model to compare. The gate never mixes models: a model change
    and a knowledge base change are different questions."""
    models = sorted({where["model"] for where in mapping.values() if where["tag"] in tags})
    if wanted:
        return wanted
    if len(models) > 1:
        raise Refused("these tags hold answers from more than one model (%s). Name one with --model." % ", ".join(models))
    if not models:
        raise Refused("no answers with the tag %s or %s in the mapping" % tuple(tags))
    return models[0]


def collect(mapping, cache, tag, model):
    """{run number: {(question id, turn): grade}} for one tag. A grade is None
    when the cache has none for that answer."""
    runs = {}
    for where in mapping.values():
        if where["tag"] != tag or where["model"] != model:
            continue
        place = (where["id"], where["turn"])
        run = runs.setdefault(where["run"], {})
        if place in run:
            raise Refused("tag %s has %s twice in run %s. Each run has to ask every question once." % (tag, turn_name(place), where["run"]))
        run[place] = grades.grade_of(cache, where["cache"])
    if not runs:
        raise Refused("no answers with the tag %s for the model %s" % (tag, model))
    return runs


def check_answered(found, tag, model):
    """Refuses a baseline with failed answers. A timeout scores 0, which would
    switch off the right-to-wrong rule for that turn and lower the bar for
    the mean, so a baseline like that lets a worse candidate through."""
    failed = [row for row in found if row["tag"] == tag and row["model"] == model and row["failed"]]
    if failed:
        first = failed[0]
        raise Refused(
            "%d answers of the baseline %s are errors such as a timeout (for example %s in run %s: %s). Record the baseline again under a new tag."
            % (len(failed), tag, turn_name((first["id"], first["turn"])), first["run"], first["answer"])
        )


def check_fair(baseline, candidate, names, allow_single):
    """Raises Refused unless both sides have the same complete, graded runs."""
    base_name, cand_name = names
    ungraded = sum(1 for runs in (baseline, candidate) for run in runs.values() for grade in run.values() if grade is None)
    if ungraded:
        raise Refused("%d answers have no grade yet. Grade the packet (see GRADING.md), then run the gate again." % ungraded)
    if len(baseline) != len(candidate):
        raise Refused("%s has %d runs and %s has %d. Both have to be asked the same number of times." % (base_name, len(baseline), cand_name, len(candidate)))
    if len(baseline) < 2 and not allow_single:
        raise Refused("only %d run per tag. One run cannot tell a real change from noise: use run.py --repeat 2 or more, or pass --allow-single." % len(baseline))
    turns = set(next(iter(baseline.values())))
    for name, runs in ((base_name, baseline), (cand_name, candidate)):
        for number, run in sorted(runs.items()):
            if set(run) != turns:
                odd = sorted(set(run) ^ turns)
                raise Refused("run %s of %s does not cover the same questions as the others (for example %s). A run that stopped early cannot be compared." % (number, name, turn_name(odd[0])))


def mean_percent(runs):
    scores = [grade["score"] for run in runs.values() for grade in run.values()]
    return 100.0 * sum(scores) / (2 * len(scores))


def compare(baseline, candidate, margin):
    """Returns (reasons the gate fails, rows for the turns that changed, both means)."""
    reasons = []
    changed = []
    for place in sorted(next(iter(baseline.values()))):
        base = [baseline[run][place] for run in sorted(baseline)]
        cand = [candidate[run][place] for run in sorted(candidate)]
        base_scores = [grade["score"] for grade in base]
        cand_scores = [grade["score"] for grade in cand]
        base_false = sum(1 for grade in base if grade.get("false_claim"))
        cand_false = sum(1 for grade in cand if grade.get("false_claim"))
        why = []
        if all(score == 2 for score in base_scores) and 0 in cand_scores:
            why.append("right in every baseline run, wrong in %d of %d candidate runs" % (cand_scores.count(0), len(cand_scores)))
        if base_false == 0 and cand_false:
            why.append("new false claim in %d of %d candidate runs" % (cand_false, len(cand)))
        for reason in why:
            reasons.append("%s: %s" % (turn_name(place), reason))
        if why or sorted(base_scores) != sorted(cand_scores) or base_false != cand_false:
            changed.append((turn_name(place), base_scores, cand_scores, base_false, cand_false, "; ".join(why)))
    base_mean = mean_percent(baseline)
    cand_mean = mean_percent(candidate)
    if base_mean - cand_mean > margin:
        reasons.append("the mean score fell by %.1f points (%.1f%% to %.1f%%), more than the margin of %.1f" % (base_mean - cand_mean, base_mean, cand_mean, margin))
    return reasons, changed, base_mean, cand_mean


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--baseline", required=True, help="tag of the pinned baseline's runs")
    parser.add_argument("--candidate", required=True, help="tag of the candidate's runs")
    parser.add_argument("--model", help="compare this model's answers; needed when the tags hold more than one")
    parser.add_argument("--margin", type=float, default=3.0, help="how many percentage points the mean may fall (default 3.0)")
    parser.add_argument("--allow-single", action="store_true", help="compare one run per tag, which cannot tell noise from change")
    parser.add_argument("--runs", default=os.path.join(HERE, "runs"))
    parser.add_argument("--results", help="the recorded answers; default results.jsonl in --runs")
    parser.add_argument("--key", default=os.path.join(HERE, "key.json"))
    parser.add_argument("--cache", default=grades.DEFAULT_CACHE)
    args = parser.parse_args(argv)

    try:
        return decide(args)
    except grades.Problem as problem:
        print("REFUSED: %s" % problem)
    except Exception as error:  # A crash must never look like a FAIL (exit 1).
        print("REFUSED: the gate stopped on an error it did not expect: %s: %s" % (type(error).__name__, error))
    return 2


def decide(args):
    if args.baseline == args.candidate:
        raise Refused("the baseline and the candidate are the same tag")
    mapping = grades.load_mapping(args.runs)
    found = grades.current(mapping, args.results or os.path.join(args.runs, "results.jsonl"), args.key)
    cache = grades.fold(args.runs, args.cache)
    model = pick_model(mapping, (args.baseline, args.candidate), args.model)
    baseline = collect(mapping, cache, args.baseline, model)
    candidate = collect(mapping, cache, args.candidate, model)
    check_answered(found, args.baseline, model)
    check_fair(baseline, candidate, (args.baseline, args.candidate), args.allow_single)

    reasons, changed, base_mean, cand_mean = compare(baseline, candidate, args.margin)

    print("model      %s" % model)
    print("baseline   %-16s %d runs  mean %5.1f%%" % (args.baseline, len(baseline), base_mean))
    print("candidate  %-16s %d runs  mean %5.1f%%" % (args.candidate, len(candidate), cand_mean))
    print("margin     %.1f points" % args.margin)
    turns = len(next(iter(baseline.values())))
    in_key = sum(len(entry) for entry in grades.load_key(args.key).values())
    print("turns      %d of %d in the answer key%s" % (turns, in_key, "" if turns == in_key else "  (a subset: this is not the whole benchmark)"))
    print()
    if changed:
        print("Turns that changed (scores per run; false claims as runs with one):")
        print("%-8s %-10s %-10s %-12s %s" % ("turn", "baseline", "candidate", "false", "breaks the gate"))
        for name, base_scores, cand_scores, base_false, cand_false, why in changed:
            row = (
                "%-8s %-10s %-10s %-12s %s"
                % (name, " ".join(map(str, base_scores)), " ".join(map(str, cand_scores)), "%d -> %d" % (base_false, cand_false), why)
            )
            print(row.rstrip())
    else:
        print("No turn changed.")
    print()
    if reasons:
        print("FAIL")
        for reason in reasons:
            print(" - " + reason)
        print("Do not ask the candidate again until it passes. Find what changed, fix it, and gate the fixed candidate.")
        return 1
    print("PASS")
    return 0


if __name__ == "__main__":
    sys.exit(main())
