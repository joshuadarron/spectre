"""Asks every benchmark question through the real pipeline and records the answers.

    python bench/run.py --tag before gemma4:e4b
    python bench/run.py --tag notes --data C:/path/to/other/data gemma4:e4b
    python bench/run.py --tag notes --data C:/path/to/other/data --repeat 3 gemma4:e4b

Each question goes through `spectre-kb ask`, so retrieval, the prompt and the
reply limits are exactly the app's. --data points SPECTRE_DATA_DIR at the
knowledge base under test; without it the real one is used and the benchmark's
questions land in its traces.

--repeat N asks every question N times. Each record carries `run`, counted
from 1 and carried on from the runs of the same tag and model already in the
output file. gate.py compares two tags across their runs.
"""
import argparse
import glob
import itertools
import json
import os
import subprocess
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)


def traces(data):
    rows = []
    for path in sorted(glob.glob(os.path.join(data, "traces", "*.jsonl"))):
        with open(path, encoding="utf-8") as lines:
            for line in lines:
                try:
                    rows.append(json.loads(line))
                except ValueError:
                    pass
    return rows


def tool_command(tool):
    """How to start the tool. A .py file is started with this Python, which is
    how the tests stand in for the real spectre-kb."""
    return [sys.executable, tool] if tool.endswith(".py") else [tool]


def runs_so_far(path, tag, model):
    """The highest run number this tag and model already have in the output file."""
    highest = 0
    if os.path.exists(path):
        with open(path, encoding="utf-8") as lines:
            for line in lines:
                if line.strip():
                    record = json.loads(line)
                    if record.get("tag", "") == tag and record.get("model") == model:
                        highest = max(highest, record.get("run", 1))
    return highest


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("models", nargs="+", help="Ollama model names")
    parser.add_argument("--tag", required=True, help="names this run, such as 'before' or a pack version")
    parser.add_argument("--data", help="SPECTRE_DATA_DIR holding the knowledge base under test")
    parser.add_argument("--tool", default=os.path.join(ROOT, "target", "release", "spectre-kb.exe"))
    parser.add_argument("--out", default=os.path.join(HERE, "runs", "results.jsonl"))
    parser.add_argument("--questions", default=os.path.join(HERE, "questions.json"))
    parser.add_argument("--repeat", type=int, default=1, help="ask every question this many times (default 1)")
    parser.add_argument("--keep-loaded", action="store_true", help="do not ask Ollama to unload the model afterwards")
    args = parser.parse_args(argv)
    if args.repeat < 1:
        parser.error("--repeat has to be 1 or more")
    tool = tool_command(args.tool)

    env = dict(os.environ)
    if args.data:
        env["SPECTRE_DATA_DIR"] = os.path.abspath(args.data)
    data = env.get("SPECTRE_DATA_DIR") or os.path.join(os.environ["APPDATA"], "spectre")
    with open(args.questions, encoding="utf-8") as file:
        questions = json.load(file)
    os.makedirs(os.path.dirname(os.path.abspath(args.out)), exist_ok=True)

    first = {model: runs_so_far(args.out, args.tag, model) + 1 for model in args.models}
    with open(args.out, "a", encoding="utf-8") as out:
        for model in args.models:
            # Loads the model; not scored.
            subprocess.run(tool + ["ask", "--model", model, "what is a ghost orb?"], env=env, capture_output=True, timeout=600)
            for run, question in itertools.product(range(first[model], first[model] + args.repeat), questions):
                before = len(traces(data))
                started = time.time()
                try:
                    done = subprocess.run(tool + ["ask", "--model", model] + question["turns"], env=env, capture_output=True, timeout=600)
                    error = done.stderr.decode("utf-8", "replace")[-300:] if done.returncode else None
                except subprocess.TimeoutExpired:
                    error = "timeout"
                new = traces(data)[before:]
                record = {
                    "tag": args.tag,
                    "model": model,
                    "run": run,
                    "id": question["id"],
                    "kind": question["kind"],
                    "wall_s": round(time.time() - started, 2),
                    "error": error,
                    "turns": [
                        {
                            "question": turn.get("question"),
                            "answer": turn.get("answer"),
                            "route": turn.get("route"),
                            "search_query": turn.get("search_query"),
                            "total_ms": turn.get("total_ms"),
                            "error": turn.get("error"),
                            "passages": ["%s - %s" % (p.get("title"), p.get("section")) for p in (turn.get("passages") or [])],
                        }
                        for turn in new
                    ],
                }
                out.write(json.dumps(record, ensure_ascii=False) + "\n")
                out.flush()
                shown = (new[-1].get("answer") or "") if new else (error or "")
                print(model, "run", run, question["id"], record["wall_s"], "s", shown[:70].replace("\n", " "), flush=True)
            if not args.keep_loaded:
                subprocess.run(["ollama", "stop", model], capture_output=True)


if __name__ == "__main__":
    main()
