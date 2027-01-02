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
KNOWLEDGE_BASE = "phasmophobia.sqlite"


def own_data(environ):
    """The folder SPECTRE itself uses on this computer (see paths.rs), or None when it cannot be worked out."""
    if os.name == "nt":
        base = environ.get("APPDATA")
    elif sys.platform == "darwin":
        base = os.path.join(os.path.expanduser("~"), "Library", "Application Support")
    else:
        base = environ.get("XDG_DATA_HOME") or os.path.join(os.path.expanduser("~"), ".local", "share")
    return os.path.join(base, "spectre") if base else None


def same_folder(one, other):
    """True when both paths are the same folder, however each is spelled
    (another case, a short name, a link)."""
    if os.path.exists(one) and os.path.exists(other):
        return os.path.samefile(one, other)
    return os.path.normcase(os.path.realpath(one)) == os.path.normcase(os.path.realpath(other))


def refusal(data, environ):
    """Why false notes must not be planted in `data`, or None when they may be."""
    if not os.path.isdir(data):
        return "%s is not a folder. Point --data at a copy of the knowledge base under test." % data
    own = own_data(environ)
    if own is None:
        return "SPECTRE's own data folder cannot be worked out (APPDATA is not set), so nothing can show that %s is not it." % data
    if same_folder(data, own):
        return "%s is SPECTRE's own data folder. False notes are only planted in a copy." % data
    inherited = environ.get("SPECTRE_DATA_DIR")
    if inherited and same_folder(data, inherited):
        return "%s is the folder SPECTRE_DATA_DIR already points at, so it is the one in use here. False notes are only planted in a copy made for this test." % data
    if not os.path.isfile(os.path.join(data, "kb", KNOWLEDGE_BASE)):
        return "%s holds no knowledge base (kb/%s). Point --data at a copy of the knowledge base under test." % (data, KNOWLEDGE_BASE)
    return None


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--data", required=True, help="SPECTRE_DATA_DIR of the copy to plant in")
    parser.add_argument("--tool", default=os.path.join(ROOT, "target", "release", "spectre-kb.exe"))
    parser.add_argument("--planted", default=os.path.join(HERE, "planted.json"))
    args = parser.parse_args(argv)

    data = os.path.abspath(args.data)
    why_not = refusal(data, os.environ)
    if why_not:
        print(why_not)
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
