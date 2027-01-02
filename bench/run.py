"""Asks every benchmark question through the real pipeline and records the answers.

    python bench/run.py --tag before gemma4:e4b
    python bench/run.py --tag notes --data C:/path/to/other/data gemma4:e4b

Each question goes through `spectre-kb ask`, so retrieval, the prompt and the
reply limits are exactly the app's. --data points SPECTRE_DATA_DIR at the
knowledge base under test; without it the real one is used and the benchmark's
questions land in its traces.
"""
import argparse
import glob
import json
import os
import subprocess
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


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("models", nargs="+", help="Ollama model names")
    parser.add_argument("--tag", required=True, help="names this run, such as 'before' or a pack version")
    parser.add_argument("--data", help="SPECTRE_DATA_DIR holding the knowledge base under test")
    parser.add_argument("--tool", default=os.path.join(ROOT, "target", "release", "spectre-kb.exe"))
    parser.add_argument("--out", default=os.path.join(HERE, "runs", "results.jsonl"))
    args = parser.parse_args()

    env = dict(os.environ)
    if args.data:
        env["SPECTRE_DATA_DIR"] = os.path.abspath(args.data)
    data = env.get("SPECTRE_DATA_DIR") or os.path.join(os.environ["APPDATA"], "spectre")
    with open(os.path.join(HERE, "questions.json"), encoding="utf-8") as file:
        questions = json.load(file)
    os.makedirs(os.path.dirname(os.path.abspath(args.out)), exist_ok=True)

    with open(args.out, "a", encoding="utf-8") as out:
        for model in args.models:
            # Loads the model; not scored.
            subprocess.run([args.tool, "ask", "--model", model, "what is a ghost orb?"], env=env, capture_output=True, timeout=600)
            for question in questions:
                before = len(traces(data))
                started = time.time()
                try:
                    done = subprocess.run([args.tool, "ask", "--model", model] + question["turns"], env=env, capture_output=True, timeout=600)
                    error = done.stderr.decode("utf-8", "replace")[-300:] if done.returncode else None
                except subprocess.TimeoutExpired:
                    error = "timeout"
                new = traces(data)[before:]
                record = {
                    "tag": args.tag,
                    "model": model,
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
                print(model, question["id"], record["wall_s"], "s", shown[:70].replace("\n", " "), flush=True)
            subprocess.run(["ollama", "stop", model], capture_output=True)


if __name__ == "__main__":
    main()
