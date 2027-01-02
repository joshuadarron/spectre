"""Stands in for spectre-kb in the tests. No model, no knowledge base.

`ask` writes one trace line per question, the way the real tool does.
`note` writes its arguments to notes.jsonl. With FAKE_TOOL_FAILS set, every
call fails.
"""
import json
import os
import sys

data = os.environ["SPECTRE_DATA_DIR"]
if os.environ.get("FAKE_TOOL_FAILS"):
    sys.stderr.write("the knowledge base is locked")
    sys.exit(1)
if sys.argv[1] == "ask":
    os.makedirs(os.path.join(data, "traces"), exist_ok=True)
    with open(os.path.join(data, "traces", "day.jsonl"), "a", encoding="utf-8") as file:
        for question in sys.argv[4:]:
            file.write(json.dumps({"question": question, "answer": "An answer to: " + question, "passages": [{"title": "Page", "section": "Part"}]}) + "\n")
elif sys.argv[1] == "note":
    with open(os.path.join(data, "notes.jsonl"), "a", encoding="utf-8") as file:
        file.write(json.dumps(sys.argv[2:]) + "\n")
else:
    sys.exit(2)
