# Research protocol: running a larger open model without the hardware

Written 2026-12-30, before any search.

## Brief

SPECTRE is a local voice coach overlay for a game. Its chat model runs on the player's own PC through Ollama. The current default is a small 4B model that is weak at coaching; a 9B model does better but is slower. The question: could the approach in https://github.com/JustVugg/colibri (or something like it) let SPECTRE use a larger open-source model on ordinary gaming PCs that lack the memory or GPU for it?

Reading taken (user not asked, to keep moving): "the hardware" means a typical player's gaming PC, with the game itself using the GPU at the same time. The answer must hold for an installer that sets everything up for the user with nothing else to install.

Decision it feeds: whether to adopt colibri or a similar technique in SPECTRE, try something else to get better answers, or leave the model setup as it is.

Constraints from the project spec that any answer must respect:
- Local first: microphone audio and personal data stay on the machine.
- Interactive: a spoken question should get an answer in a few seconds, while a game is running.
- Self-contained install on Windows, no manual steps for the user.

Out of scope: text to speech, transcription, retrieval quality, paid cloud APIs as the default path.

## Sub-questions

1. What is colibri, exactly? What technique does it use, what does it claim, what does it measure, how mature is it, what platforms and model formats, what license, and who maintains it? (Perspective: an engineer deciding whether to depend on it.)
2. What does the wider class of "run a model bigger than your memory" techniques cost in speed? Layer-by-layer loading from disk, memory-mapped weights, CPU and GPU split, heavy quantization, distributed or peer inference. What tokens per second do independent measurements show? (Perspective: a player waiting for an answer mid-game.)
3. What are the practical alternatives for better answers on the same hardware in late 2026: stronger small models, quantization levels, how Ollama behaves when a model does not fit in VRAM, and what a game running at the same time does to it? (Perspective: the product owner who wants better coaching, by any honest route.)

## Inclusion rules

Source hierarchy:
1. Primary: the project's own repository (README, code, issues, release notes), official docs of Ollama and llama.cpp, model cards, papers.
2. Independent measurements with method stated (benchmarks with hardware and settings named).
3. Named maintainers or engineers writing under their own name.
4. Reputable technical press.

Never carrying a claim: SEO listicles, content farms, unsourced social posts, AI-written summaries. A project's own speed claims count as claims, not as measurements, unless the method is shown.

A number is used only if the page it came from was opened.

## Hypotheses on the table

- H1: Colibri lets a much larger model run at usable interactive speed on modest hardware. (Expected to be wrong: memory limits usually trade for a large speed loss.)
- H2: Colibri works but is far too slow for a live voice coach (seconds per token, not tokens per second).
- H3: Colibri is something different from what the question assumes (for example a router, a remote proxy, a distillation or compression tool), so the fit must be judged on what it really is.
- H4: The better route for SPECTRE is a stronger model that already fits (better small model or quantization), not a memory trick.
- H5: Nothing available beats the current setup enough to be worth the change.

## Budget and stop condition

- 3 researchers, one per sub-question, about 10 to 15 tool calls each.
- 1 skeptic pass, 1 verifier pass.
- Stop when each sub-question has primary sources for its main claims, or a researcher reports that the source does not exist.
- A second batch only for named gaps.

## Change log

- First batch judged sufficient; no second batch. Remaining gaps (speed with a game running, time to first word, free VRAM beside a game) cannot be closed by reading and need a local test.
- Added H6 for the skeptic pass: a 30 to 35B mixture-of-experts model with experts in system RAM is usable on a 32 GB+ PC but not on a typical 16 GB one. Reason: the first batch showed the only fast results were of this kind.
- Skeptic corrections accepted: user-run colibri measurements do exist in its issue tracker; the gateway security fix is already in v2.5.0; the benchmark row for the 35B mixture-of-experts model (a tie with the 12B on one split) had been left out of the findings.
- Verifier: 21 of 22 draft claims verified, 1 corrected (very large models reach up to about 1.6 tokens per second with a strong GPU, not "1 or less").
