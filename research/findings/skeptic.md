# Skeptic pass

2026-12-30. Read only: nothing downloaded, installed or run. The findings do not state a single conclusion, so I took the leading one to be: "colibri is not the route for a live coach; a stronger model that already fits is (H4)".

Labels: "opened" means I read the page, raw text or API output. "My inference" and "my arithmetic" are not measurements.

## 1. Key assumptions, weakest first

| # | assumption | strength | why |
|---|---|---|---|
| 1 | A model that fits when the PC is idle still fits, and is still fast, while the game runs | Weakest | No findings file has a measurement with a game running, and I found none. This undermines H4 as much as H6. The alternatives file itself infers that 12B (7.2 GB before context) will not sit beside a game on an 8 GB card, the most common size. |
| 2 | A 12B or 9B model would coach noticeably better than the 4B | Weak | Rests on one preprint of general instruction following, with precision not stated, plus vendor cards. No coaching test. The same preprint shows only 53.0 to 56.8 on rubric score from Qwen3.5 4B to 9B. |
| 3 | A 35B MoE gives better answers than a 9B to 12B dense model | Weak | The findings never test this, though it is the reason to want colibri. The one like-for-like source shows a tie with Gemma 4 12B (section 3). |
| 4 | About 10 tok/s generation is the usable floor | Weak as a test | It ignores time to first word. For colibri on CPU, prompt reading is the larger problem (section 3). |
| 5 | Colibri's published speeds transfer to player PCs | Weak | Self-reported, warm cache, no game. A 32 GB laptop was the smallest machine for the 35B figures. |
| 6 | Players have RAM to spare for experts | Weak | Survey RAM is total RAM. Windows and the game come out of it first. |
| 7 | Colibri is a real engine that does what it says | Strong | Code, issues and user reports agree. |

## 2. Competing hypotheses

C = consistent, I = inconsistent, N = neutral. H6 as stated has two halves: usable on a 32 GB+ gaming PC, and not usable on a 16 GB one. "Usable" means live, beside a game.

| evidence | H1 | H2 | H3 | H4 | H5 | H6 |
|---|---|---|---|---|---|---|
| Colibri is a real local MoE engine with expert streaming (code read by researcher) | C | C | I | N | N | C |
| Very large models run at 0.05 to 1.6 tok/s on 25 to 32 GB PCs (project's figures) | I | C | N | C | C | N |
| 35B-A3B in colibri: about 9 to 11 tok/s on a 32 GB, GTX 1650 laptop | C | I | N | N | N | C |
| Same class of laptop: prompt read at about 45 tok/s on CPU, 14 to 15 with the CUDA tier (issue 2211) | I | C | N | C | C | I |
| llama.cpp, 35B-A3B Q4, all experts on CPU, 8 GB RTX 2080, 32 GB DDR4: about 31 tok/s, prompt 317+ tok/s | N | N | N | N | I | C |
| llama.cpp, 35B-A3B IQ3, RTX 3060, 31 GB RAM: 19.7 to 22.9 tok/s | N | N | N | N | I | C |
| 35B-A3B at 2-bit on 16 GB RAM, idle PC: 4.6 to 8.3 tok/s with no GPU; 29.9 with an 8 GB RTX 3070 | N | N | N | N | N | I |
| 30B MoE Q8 (32 GB file), 16 GB RAM, streamed from SSD: 2.5 to 4.3 tok/s | I | C | N | C | N | C |
| Colibri measured slower than llama.cpp or Ollama on the same file (two user reports) | I | C | N | C | C | N |
| ComplexIF: Qwen3.5 35B-A3B ties Gemma 4 12B | N | N | N | C | N | N |
| ComplexIF: Gemma 4 12B beats Qwen3.5 9B and 4B | N | N | N | C | I | N |
| 12B file is 7.2 GB; most common card is 8 GB, shared with a game | N | N | N | I | C | N |
| Unsigned installer, antivirus detections, weekly-scale change | N | N | N | C | C | N |
| No measurement with a game running | N | N | N | N | N | N |
| **Inconsistent count** | **4** | **1** | **1** | **1** | **3** | **2** |

Reading the counts:

- H3 has one inconsistency, but it is decisive: colibri is what the question assumed. Discard it.
- H1 is the worst supported.
- H2 is right for very large models. For the 35B class it is right about the wait for the first word, not about generation speed.
- H4 has the least damaging inconsistency overall, but that inconsistency covers the most common card. **H4 is supported for cards with room to spare (roughly 12 GB and up), not shown for 8 GB.**
- H6 survives on speed in llama.cpp, not specifically in colibri. Its "not on 16 GB" half is an inference about RAM left over by a game; on an idle 16 GB PC it is contradicted.
- H5 cannot be ruled out for 8 GB players. Nobody has shown a better model running beside a game on that card.

## 3. Strongest evidence against the leading conclusion

### 3a. Evidence that MoE offload is better than the conclusion implies

- **About 31 tok/s on an old 8 GB PC.** Qwen3.6-35B-A3B Q4_K_S (19.17 GiB), Ryzen 2600, 32 GB DDR4, RTX 2080, llama.cpp with every expert layer on the CPU: 30.92 tok/s generation and 317 tok/s prompt at default batch, up to 1,189 with `--ubatch-size 4096`, which the author says needs about 6 GB VRAM. Source: https://lemmy.world/post/50066075 (opened, raw text checked). One pseudonymous user, llama-bench output shown, no game, and the author discusses Linux settings. With the RTX 3060 result already in the findings, that is two separate reports above 19 tok/s.
- **It may need less VRAM than a 12B.** The RTX 3060 test in the findings used 4.5 GB of VRAM with 35 expert layers on the CPU, at a 64k context, against a 7.2 GB file before context for Gemma 4 12B QAT. On an 8 GB card with 32 GB RAM, offload could therefore leave more room for the game. The cost moves to CPU and memory bandwidth, which games also use. My inference; untested.
- **16 GB is not a hard wall when idle.** Qwen4-35B-A3B at 2-bit (UD-IQ2_XXS) in llama.cpp on a 16 GB, 8-core Xeon with no GPU: 4.6 to 8.3 tok/s, 11.1 GB peak resident, a 7,729-token prompt took about 2 min 18 s. The author would not use it interactively. Source: https://hackernoon.com/i-ran-qwen4-on-a-cpu-with-16gb-ram-and-put-it-up-against-gemini-flash (opened). An RTX 3070 8 GB, 16 GB RAM setup reached 29.9 tok/s with Qwen3.5-35B-A3B IQ2_XXS after heavy tuning, and 3.7 with the wrong thread count. Source: https://dev.to/alexchen31337/770-experiments-to-squeeze-30-toks-out-of-a-35b-moe-model-on-a-500-gpu-4il5 (opened). With 11 GB resident, a 16 GB PC has little left for Windows and a game (my inference).

### 3b. Colibri measurements by people other than the maintainer

The findings say none were found. That needs correcting: users have posted several, with method, in the project's own issue tracker. They are not the maintainer's numbers, but they sit in the project's venue and some ran development builds.

| report | setup | result |
|---|---|---|
| [2211](https://github.com/JustVugg/colibri/issues/2211) | Qwen3.6-35B-A3B int4, i5-10500H, 32 GB, GTX 1650 Max-Q 4 GB, Linux | CPU 10.91 tok/s, prompt 46.2. With the CUDA tier 9.23 tok/s, prompt 14.2: the GPU made it slower. Rerun gave similar results. |
| [3325](https://github.com/JustVugg/colibri/issues/3325) | Quadro P5200 16 GB, 64 GB RAM, Windows, v2.4.0 Vulkan | Qwen4-35B-A3B Q5: 9.7 to 10.1 tok/s after a 14.3K-token prompt. Qwen3.6-35B-A3B: about 7, falling to 3.1 after 38K tokens. |
| [2189](https://github.com/JustVugg/colibri/issues/2189) | Qwen3.8-Flash-Next (76 GB), Windows, 96 GB RAM, CPU only | Colibri 1.5 to 1.9 tok/s against 8.6 to 10.1 for llama.cpp on the same file. Some fixes merged; the maintainer wrote "The speed gap is still open", then closed it for lack of follow-up. |
| [2921](https://github.com/JustVugg/colibri/issues/2921) | OLMoE Q4, MacBook Air M5 16 GB, v2.1.0 | 13 to 14 tok/s against about 145 for Ollama on the same file. Colibri's engine for that model is CPU only, so this is CPU against GPU. |

I found no controlled colibri against llama.cpp comparison on a 35B-A3B model with a typical gaming card. The two same-file comparisons use other models. "Slower than llama.cpp for our case" is likely but not shown.

### 3c. Is 9 to 11 tok/s on the GTX 1650 laptop plausible?

Yes.

- Issue 2211 reports about 11 tok/s on the same CPU, RAM size and GPU family. It used Qwen3.6, where the guide's figure is for Qwen4. It may be the same physical laptop as the guide's "machine E", so treat it as corroboration, not independent replication.
- My arithmetic: the docs give 40 layers, 8 routed experts a token per layer and 1.69 MiB per int4 expert, or about 540 MiB of expert reads per token. At 11 tok/s that is about 6 GB/s, far below dual-channel DDR4 bandwidth.

The claim misleads in three ways:

- **The GTX 1650 is not the reason it works.** The guide says the card was unused except in the Vulkan rows, and Vulkan added about 1 tok/s. The project's own notes say "The card did not raise the warm speed; it removed the dips".
- **It is a 32 GB result.** Peak memory was 21 to 23 GB, warm cache, thinking off. On the CPU, two answers fell to 3.6 and 4.4 tok/s when experts missed the cache. Source: https://github.com/JustVugg/colibri/blob/main/docs/qwen38.md (opened).
- **First-word delay is left out.** At 46 tok/s, a 1,000-token prompt takes about 22 s before the first word; at 14 tok/s, about 70 s (my arithmetic, uncached prompt). That alone fails "a few seconds" on this laptop. Prompt reuse may help repeated prefixes, but changing game context would still have to be read. A faster GPU improves this a lot.

### 3d. Answer quality: heavily quantized 35B-A3B against 9B to 12B dense

- ComplexIF, thinking off, rubric / verifiable task-level: **Qwen3.5 35B-A3B 61.8 / 20.1; Gemma 4 12B 61.8 / 23.5**; Qwen3.5 9B 56.8 / 15.8; Qwen3.5 4B 53.0 / 14.8. Source: https://arxiv.org/html/2611.29775 (opened; scores matched against the raw page text). The findings quote this paper but omit the 35B-A3B row, the most decision-relevant one.
- Limits: this is Qwen3.5, not the newer Qwen3.6 or Qwen4 35B-A3B, which were not tested. Precision is not stated, so it says nothing direct about 2 to 4 bit files.
- I found no head-to-head of a 2 to 4 bit 35B-A3B against a 9B or 12B. The RTX 3070 article reports only a small perplexity change between its 2-bit and 3-bit files, on its own test set.
- The paper confirms the claim the findings marked unverified: Qwen3.5 9B with thinking on and greedy decoding looped on 907 of 1,245 verifiable tasks; recommended settings cut budget exhaustion to 2.1%.

### 3e. Trust and reliability

- **Antivirus.** F-Secure flagged the v2.5.0 Windows installer, checksum matching the release ([3674](https://github.com/JustVugg/colibri/issues/3674), 2026-12-29, open). Microsoft Defender flagged v1.1.0 as a trojan ([527](https://github.com/JustVugg/colibri/issues/527), July). The maintainer calls the F-Secure case a false positive and plans signing in "the coming weeks"; release notes say "Not signed yet". I saw no evidence of malware. For an app that silently installs its dependencies, a quarantined engine is still a failed install.
- **The gateway issue is out of date as a current risk.** Issue 3615 (no Host or Origin check) is still open, but its reporter said the code was not yet in a release, the fix (PR 3633) merged on 2026-12-27, and the v2.5.0 source contains Host and Origin checks. The cut-reply bug (3618) was fixed in the same PR. I read the code but did not test it.
- **A wrong-output bug hits the developer's GPU generation.** On an RTX 2080 SUPER, v2.4.0 and v2.5.0 answer fluently but ignore the prompt with the Qwen3.6 int4 container on CUDA ([3651](https://github.com/JustVugg/colibri/issues/3651)). The maintainer traced it to kernels compiled only for newer cards. The RTX 2080 Ti is also Turing, so I expect it to be affected (my inference). The fix merged to `dev` on 2026-12-30, after v2.5.0. Vulkan and a setting are workarounds.
- **Long-running server bug.** One CUDA setup returned garbled text after about 40 requests ([2764](https://github.com/JustVugg/colibri/issues/2764)); fixed and confirmed by the reporter in November. A coach left running all session has that usage pattern.
- In fairness, the maintainer responds quickly and in detail, and most of these reports were fixed within days.

### 3f. LLM speed with a game running

Not found, in two searches. An LTT Labs article titled "Local AI: your gaming rig's second job" returned HTTP 403, so I use nothing from it. A game-banter report I opened (https://chimeraforge.vercel.app/reports/technical-report-108) does not say whether a game was running. This remains the largest gap.

### 3g. Repository facts, checked with `gh api`

- Confirmed: created 2026-07-01, 58,065 stars, 6,989 forks, 444 watchers, Apache-2.0, 7,948 commits, latest release v2.5.0 on 2026-12-28.
- The top contributor has 4,886 commits, about 27 a day over six months (my arithmetic). That is a one-maintainer dependency with a very high rate of change.
- I could not check whether the star growth is organic: the stargazer endpoint returned 404. Release downloads do show use, for example 18,001 for the v2.4.0 Windows zip and 9,681 for its CUDA zip. Stars should carry no weight either way.

## 4. Single-source claims and shared origins

**One original source, repeated**

- Every colibri speed in colibri.md comes from the project's own docs. README, guide and model pages are one source, not three.
- The GTX 1650 figure is one laptop. Issue 2211 may be the same one.
- "MoE offload reaches 9 to 23 tok/s" in techniques.md rests on two hobbyist reports, both on an RTX 3060. The RTX 2080 report above is a third.
- All Gemma 4 QAT quality claims trace to Google.
- The expert-streaming results in techniques.md come mostly from authors of streaming patches or engines.

**Single source**

- Gemma 4 12B above Qwen3.5 9B on multi-turn instructions: one preprint.
- Qwen2.5-32B at 10.8 tok/s on an 8 GB laptop GPU: one pseudonymous post. The findings already doubt its VRAM figure. Do not use it as a load-bearing number.
- AirLLM seconds per token: individual user reports, one possibly a bug.
- Player hardware: one survey. It is the right source, but it covers all Steam users, not this game's players.
- RTX 2080 Ti at 45 tok/s: one repository, for a 14B model that is not a candidate, quantization not stated.

**Needs correcting in the findings**

- colibri.md: "No independent measurement with named hardware and method was found". See 3b.
- colibri.md: issues 3615 and 3618 are listed as open problems without noting that fixes are in v2.5.0.
- alternatives.md: add the 35B-A3B row, and upgrade the repetition-loop claim to verified.
- Unresolved: the guide says the Windows CUDA library supports compute capability 7.5 and newer, while the user in 3325 says the v2.4.0 CUDA package needs 8.0+. This decides whether the RTX 2080 Ti is supported there.

## What I would change in the conclusion

1. **Keep "do not adopt colibri", but change the reason.** It is not that it cannot reach 10 tok/s: a 35B MoE does. The reasons are slow prompt reading on weak GPUs, no shown advantage over llama.cpp, an unsigned installer with antivirus detections, a wrong-output bug on Turing cards in the current release, and dependence on one maintainer.
2. **Separate colibri from the technique.** Expert offload in llama.cpp has better evidence on gaming hardware. Treat it as a possible optional tier for PCs with 32 GB+ RAM. I did not check whether Ollama exposes the same control.
3. **Do not claim the 35B MoE would coach better.** The one comparable test shows a tie with Gemma 4 12B, for an older Qwen version.
4. **Do not present the 12B as the answer for typical players.** It is a candidate for cards with 12 GB or more. For 8 GB cards the honest answer is that nothing has been shown to beat the current default beside a running game.
5. **Make the recommendation conditional on one local test.** With the game running, on the developer's PC, compare the 4B, the 9B, the 12B QAT and a 35B-A3B with experts in RAM. Record time to first word on a real coaching prompt, tok/s, game frame rate, free VRAM and RAM, and blind-rate the answers. That PC has 11 GB VRAM and 64 GB RAM, so it cannot stand in for an 8 GB / 16 GB player without limiting both.
