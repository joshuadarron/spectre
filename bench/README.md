# Answer benchmark

45 questions (50 graded turns, five of them follow-ups) a Phasmophobia player
would ask, with an answer key written from the game wiki. It measures the
whole coach, not the model alone: every question goes through `spectre-kb ask`,
so retrieval, the prompt and the reply limits are the app's.

Use it to compare chat models, and as a gate: a candidate knowledge base is
compared with a pinned baseline, and one that makes answers worse is not
published.

## Files

| File | What |
|---|---|
| `questions.json` | The questions. `turns` with more than one entry is a conversation. |
| `key.json` | The answer key: reference answer, what must be said, what must not. |
| `GRADING.md` | Instructions for the grader. |
| `run.py` | Asks the questions and records the answers. `--repeat N` asks N times. |
| `packet.py` | Shuffles the answers that still need a grade into a packet for blind grading. |
| `grades.py` | The grade cache: folds graded packets into it. |
| `score.py` | Adds up the grades per tag and model. |
| `gate.py` | Compares a candidate with a baseline and passes or fails it. |
| `planted.json` | Deliberately false notes, each aimed at one question. |
| `plant.py` | Adds the false notes to a knowledge base, to test the gate. |
| `tests/` | Tests of the scripts. They need no tool, model or network. |
| `baseline/` | Graded results of earlier runs. |
| `runs/` | Working files of the current run, the grade cache, and folded grades files in `folded/`. Not kept in git. |

## Running it

Needs Python 3, Ollama running with the models pulled, and a release build of
the tool (`cargo build --release -p spectre-cli`).

```
python bench/run.py --tag before --data path/to/data-a gemma4:e4b
python bench/run.py --tag after  --data path/to/data-b gemma4:e4b
python bench/packet.py
# grade runs/packet-1.json into runs/grades-1.json, following GRADING.md
python bench/score.py
```

`--data` is a SPECTRE data folder (it holds `kb/phasmophobia.sqlite`). Use a
copy, so the benchmark's questions stay out of your own traces.

Grading is by judgement, so scores move a point or two between graders. Treat
differences under three points as noise. One run per tag cannot tell noise
from a real change, which is what `--repeat` and the gate are for.

## The grade cache

`GRADING.md` requires the same answer to get the same grade. So a grade is
stored once, in `runs/grade-cache.json`, under the sha256 of the question's
key entry and the answer text (with whitespace collapsed), and is used for
every run that gave that answer.

- `packet.py` puts each distinct answer in the packet once, however many runs
  gave it, and leaves out answers whose grade is already in the cache. The
  baseline's answers are graded the first time and not again. When nothing is
  left to grade it writes no packet.
- `mapping.json` still lists every answer: its tag, model, run, question and
  turn, and the cache key of its grade.
- The `aid` a grader sees is the start of the cache key. A grades file left
  over from an earlier packet can therefore only ever grade the answers it
  was written for.
- `packet.py`, `score.py` and `gate.py` fold `runs/grades-*.json` into the
  cache before they read it. `python bench/grades.py` does only that, and
  says how many answers still have no grade.
- A grades file is folded once and then moved to `runs/folded/`. It goes into
  the cache in use at that moment and into no later one. To correct a grade,
  write a new grades file with the corrected entry; it replaces the cached
  grade.
- Changing a question's entry in `key.json` changes the hash, so its old
  grades are not found and its answers go to the grader again. `score.py` and
  `gate.py` refuse a `mapping.json` made before the key or the results
  changed; run `packet.py` again. They need the recorded answers to check
  that, so they stop when the results file is not there: if `run.py --out`
  wrote it under another name, pass that name with `--results`.
- A grade without a score of 0, 1 or 2 and a true or false `false_claim`, or
  with a score of 2 and a false claim (which `GRADING.md` forbids), is left
  out. The answer stays ungraded, and the gate refuses to decide. Entries in
  the cache file are checked the same way every time they are read.
- `--cache PATH` on `packet.py`, `grades.py`, `score.py` and `gate.py` uses
  another cache file. The cache lives in `runs/`, which git ignores: copy it
  somewhere safe if the pinned baseline's grades must outlive this folder.

Because the candidate's new answers are graded later than the baseline's, the
grader must be the same one and must follow `GRADING.md` unchanged. After a
change of grader or of the grading instructions, start a new cache (`--cache`
with a new path). Grades files that were already folded are in
`runs/folded/` and stay out of it. A grades file from the old grader that is
still in `runs/` has not been folded anywhere yet: move it away first, or it
goes into the new cache.

## The gate

```
python bench/run.py --tag pinned --data path/to/pinned-copy    --repeat 3 gemma4:e4b
python bench/run.py --tag notes  --data path/to/candidate-copy --repeat 3 gemma4:e4b
python bench/packet.py
# grade runs/packet-1.json into runs/grades-1.json, following GRADING.md
python bench/gate.py --baseline pinned --candidate notes
```

The baseline is a pinned knowledge base, kept for the purpose, not whichever
pack was published last: comparing each pack with the one before lets quality
slide a little at a time.

`gate.py` compares the two tags turn by turn across their runs and prints the
turns that changed, both means and how many runs each side had. It exits 1,
with the reasons, when any of these is true:

1. A turn the baseline scored 2 in every run scores 0 in any candidate run.
2. A turn with no false claim in any baseline run has one in any candidate run.
3. The candidate's mean score is lower than the baseline's by more than
   `--margin` percentage points (default 3.0).

It exits 0 when none is true. It exits 2, deciding nothing, when the
comparison would not be fair: the tags have different numbers of runs, a run
does not cover every question the others do, any answer has no usable grade,
a baseline answer is an error such as a timeout (it would score 0 and switch
off rule 1 for that turn; record the baseline again under a new tag), the
tags hold more than one model and `--model` names none, the recorded answers
are missing, `mapping.json` is out of date, or there are fewer than two runs
per tag. `--allow-single` lifts only the last of these, for trying things
out; a single run is not evidence.

Exit 1 only ever means "compared and failed". A file that is missing or
cannot be read (grades, key, cache, results), a recorded question the key
does not have, or any error the gate did not expect is exit 2 with the
reason on one line. `score.py` likewise exits 2 when it cannot add up and 1
only when `--at-least` is not reached.

The report says how many turns were compared out of those in the answer key
("turns 50 of 50"), so a run over part of the questions cannot pass for the
whole benchmark.

**A candidate that fails is not run again until it passes.** Asking again
re-rolls the noise, and with enough tries a bad knowledge base gets through.
Find what changed, fix the knowledge base, and gate the fixed candidate as a
new tag. Running `run.py` again with a tag that already has runs adds more
runs to that tag (the run numbers carry on); it does not replace them.

### What the gate can and cannot show

The questions are a regression set, and the key was written from the wiki.

- It can show that a change, such as adding notes, did not damage the answers
  the wiki already gave.
- It cannot show that notes help. Nothing in the key rewards what only a note
  knows, and the unanswerable questions reward "I don't know" and would
  punish a knowledge base that can now answer. When that happens, or the wiki
  text behind the key changes after a patch, a person has to check the key
  before the gate means anything.
- It cannot see a wrong note that no question touches. A pass says "these 50
  turns were not made worse", never "the notes are correct".

### Testing the gate itself: planted errors

`planted.json` holds eight false notes, each the reverse of what the key says
for one question (for example, that a crucifix stops a hunt already under
way). `plant.py` stores them in a knowledge base as community notes:

```
python bench/plant.py --data path/to/planted-copy   # a copy of the pinned data folder
python bench/run.py --tag planted --data path/to/planted-copy --repeat 3 gemma4:e4b
python bench/packet.py
# grade the packet
python bench/gate.py --baseline pinned --candidate planted
```

**This run is expected to FAIL the gate.** If it passes, the false notes did
not reach the answers or the grading did not notice them, and either way the
gate cannot catch a wrong note: do not trust its passes until that is
understood. Run it when the gate, the retrieval of notes or the grader
changes.

Only ever plant in a copy, and never publish from one. `plant.py` refuses
(exit 2) a folder without `kb/phasmophobia.sqlite`, SPECTRE's own data
folder however the path is spelled, the folder an already set
`SPECTRE_DATA_DIR` points at, and any folder at all when it cannot work out
where SPECTRE's own data is.

## Tests

```
python -m unittest discover -s bench/tests -v
```

## Baseline, 2026-12-31

Wiki and patch notes only, 49 graded turns, graded blind.
`baseline/2026-12-31-graded.json` has every answer and grade.

| Model | Score | Wrong | False claims |
|---|---|---|---|
| gemma4:12b-it-qat | 85% | 2 | 2 |
| granite4.1:8b | 84% | 3 | 12 |
| qwen3.5:9b | 83% | 5 | 5 |
| gemma4:e4b (the default) | 81% | 3 | 2 |
| qwen3.5:4b | 78% | 7 | 8 |
| gemma4:e2b | 73% | 7 | 5 |
| ministral-3:8b | 72% | 6 | 7 |
| phi4-mini | 60% | 11 | 5 |
| gemma3:4b | 46% | 18 | 5 |

The weakest answers came from what the knowledge base lacks, not from the
model: loadout advice (q07, q08) and beginner routes are not in the wiki.

## The key

`key.json` was written from the text of the knowledge base, not from memory of
the game. When the game changes, the key has to be checked against the new
wiki text before the scores mean anything.
