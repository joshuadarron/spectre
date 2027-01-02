"""Adds deliberately false notes to a knowledge base, to test the gate itself.

    python bench/plant.py --data path/to/a-copy-of-the-candidate

Each entry of planted.json is a false statement aimed at one benchmark
question. They are stored with `spectre-kb note <text> --authority community`,
the way a wrong note from a video would be. A knowledge base with these notes
is expected to FAIL gate.py. If it passes, the gate cannot see wrong notes and
its passes mean nothing.

--data is required and has to be a copy: never plant in a knowledge base that
anyone will use or publish.
"""
import argparse
import json
import os
import subprocess
import sys

from run import tool_command

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)


def own_data():
    """The folder SPECTRE itself uses on this computer, when it can be told."""
    return os.path.join(os.environ["APPDATA"], "spectre") if os.environ.get("APPDATA") else None


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--data", required=True, help="SPECTRE_DATA_DIR of the copy to plant in")
    parser.add_argument("--tool", default=os.path.join(ROOT, "target", "release", "spectre-kb.exe"))
    parser.add_argument("--planted", default=os.path.join(HERE, "planted.json"))
    args = parser.parse_args(argv)

    data = os.path.abspath(args.data)
    if not os.path.isdir(data):
        print("%s is not a folder. Point --data at a copy of the knowledge base under test." % data)
        return 2
    own = own_data()
    if own and os.path.normcase(os.path.abspath(own)) == os.path.normcase(data):
        print("%s is SPECTRE's own data folder. False notes are only planted in a copy." % data)
        return 2

    with open(args.planted, encoding="utf-8") as file:
        planted = json.load(file)
    env = dict(os.environ, SPECTRE_DATA_DIR=data)
    failed = 0
    for entry in planted:
        done = subprocess.run(tool_command(args.tool) + ["note", entry["note"], "--authority", "community"], env=env, capture_output=True, timeout=600)
        if done.returncode:
            failed += 1
            print("NOT planted (%s): %s" % (entry["question"], done.stderr.decode("utf-8", "replace")[-300:].strip()))
        else:
            print("planted against %s: %s" % (entry["question"], entry["note"]))
    if failed:
        print("%d of %d notes were not stored. A gate run on this folder does not test the gate." % (failed, len(planted)))
        return 1
    print("%d false notes stored in %s. gate.py is expected to fail for a run on this folder." % (len(planted), data))
    return 0


if __name__ == "__main__":
    sys.exit(main())
