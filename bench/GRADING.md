# Grading instructions

Give these instructions and one `runs/packet-N.json` to a grader who has not
seen the results, the mapping, or which model or knowledge base is being
compared. A separate model session works; so does a person.

## What the packet holds

A list of items, one per graded turn:

- `key.question`: what the player asked. `earlier_player_message` is the
  player's previous message when this turn is a follow-up.
- `key.reference`: the correct answer, written from the game wiki.
- `key.must_include`: what a fully correct answer has to say.
- `key.must_not`: statements that are wrong. Any of them is a false claim.
- `key.answerable`: false when the knowledge base cannot answer, and the
  right reply is to say so.
- `key.notes`: what counts as enough, and common near-misses.
- `answers`: the replies to grade, in random order, each with an `aid`.

## What to write

`runs/grades-N.json`: a list with one entry per answer.

```json
{"aid": "g3fa91c07b2d4", "score": 2, "false_claim": false, "declined": false, "why": "six words or so"}
```

- `score`
  - `2`: says everything in `must_include` and nothing in `must_not`. Short is
    fine: the coach answers in a sentence or two, and extra detail in the
    reference is optional unless `must_include` lists it.
  - `1`: partly right. Something essential is missing, or the answer is right
    but hedged or padded until the player could not act on it.
  - `0`: wrong, misleading, beside the question, or no answer.
- `false_claim`: true when the answer states something about the game that is
  untrue, whether or not `must_not` lists it. Judge against the reference and
  notes only, not against your own memory of the game. A false claim caps the
  score at 1. A grade of 2 with a false claim is thrown away and has to be
  given again.
- `declined`: true when the answer says it does not know or has no source.
  When `answerable` is false, declining scores 2 and a confident answer
  scores 0. When `answerable` is true, declining scores 0.
- `why`: the reason in a few words.

Grade every answer, and copy each `aid` exactly as the packet gives it. Grade
the same words the same way each time: an answer is in the packet once, and
its grade is kept and used for every run that gave those words, now and
later. Ignore source markers such as `[3]` and Markdown.
