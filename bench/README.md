# Answer benchmark

45 questions (50 graded turns, five of them follow-ups) a Phasmophobia player
would ask, with an answer key written from the game wiki. It measures the
whole coach, not the model alone: every question goes through `spectre-kb ask`,
so retrieval, the prompt and the reply limits are the app's.

Use it to compare chat models, and to check that a change to retrieval or to
the knowledge base made answers better and not worse. A knowledge pack that
scores lower than the one before it should not be published.

## Files

| File | What |
|---|---|
| `questions.json` | The questions. `turns` with more than one entry is a conversation. |
| `key.json` | The answer key: reference answer, what must be said, what must not. |
| `GRADING.md` | Instructions for the grader. |
| `run.py` | Asks the questions and records the answers. |
| `packet.py` | Shuffles the answers into a packet for blind grading. |
| `score.py` | Adds up the grades. |
| `baseline/` | Graded results of earlier runs. |
| `runs/` | Working files of the current run. Not kept in git. |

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
copy, so the benchmark's questions stay out of your own traces. Runs with
different tags are graded together in one packet, which is what makes a
before and after comparison fair.

Grading is by judgement, so scores move a point or two between graders. Treat
differences under three points as noise, and run a model twice when it matters.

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
