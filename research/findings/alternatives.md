# Alternatives: better answers on the same hardware, without a memory trick

Researcher notes, 2026-12-30. Pages were read through a fetch tool that returns a model-made extraction, so the verifier should re-check load-bearing wording against the live page. "Grade" is the source grade. llamaperf rows are anonymous community reports with incomplete settings and are graded weak.

## Claims: Ollama behaviour

| claim | source | where in the source | grade | confidence |
|---|---|---|---|---|
| `ollama ps` has a Processor column: "100% GPU", "100% CPU", or a split such as "48%/52% CPU/GPU" meaning the model is partly in system memory. | [Ollama FAQ](https://docs.ollama.com/faq) | GPU loading section | primary | high |
| Default context depends on VRAM: under 24 GiB gets 4k, 24 to 48 GiB gets 32k, 48 GiB or more gets 256k. A larger context needs more memory. The docs say to verify the split with `ollama ps`. | [Ollama context length](https://docs.ollama.com/context-length) | whole page | primary | high |
| Models stay loaded for 5 minutes by default; `keep_alive` (API) or `OLLAMA_KEEP_ALIVE` changes this, and 0 unloads at once. | [Ollama FAQ](https://docs.ollama.com/faq) | keep_alive section | primary | high |
| Flash Attention is used automatically when backend and device support it; `OLLAMA_FLASH_ATTENTION=1` forces it. | [Ollama FAQ](https://docs.ollama.com/faq) | Flash Attention section | primary | high |
| `OLLAMA_KV_CACHE_TYPE` defaults to f16; q8_0 uses about half the KV-cache memory "with a very small loss in precision". Requires Flash Attention. This saves context memory only, not weight memory. | [Ollama FAQ](https://docs.ollama.com/faq) | KV cache section | primary | high |
| Parallel requests multiply context memory (2K context with 4 parallel becomes 8K). | [Ollama FAQ](https://docs.ollama.com/faq) | concurrency section | primary | high |
| `OLLAMA_GPU_OVERHEAD` exists to "Reserve a portion of VRAM per GPU (bytes)". `OLLAMA_MAX_LOADED_MODELS` caps loaded models per GPU. | [ollama envconfig/config.go](https://raw.githubusercontent.com/ollama/ollama/main/envconfig/config.go) | AsMap() entries | primary | medium (presence in code does not show the current scheduler honours it) |

## Claims: model sizes (download size on ollama.com, not runtime VRAM)

| claim | source | where in the source | grade | confidence |
|---|---|---|---|---|
| `gemma4:e4b-it-qat` 6.1 GB; `e4b-it-q4_K_M` 6.6 GB; `e2b-it-qat` 4.3 GB. | [Ollama gemma4 tags](https://ollama.com/library/gemma4/tags) | tag list | primary | high |
| `gemma4:12b-it-qat` 7.2 GB; `12b-it-q4_K_M` 8.0 GB; `12b-it-q8_0` 13 GB. `26b-a4b-it-qat` 16 GB. | same | tag list | primary | high |
| `qwen3.5:4b-q4_K_M` 3.3 GB; `qwen3.5:9b-q4_K_M` 6.6 GB; `9b-q8_0` 10 GB. No QAT tags listed. | [Ollama qwen3.5 tags](https://ollama.com/library/qwen3.5/tags) | tag list | primary | high |
| The five qwen3.6 tags shown are all 18 GB or more. The page shows only some tags. | [Ollama qwen3.6](https://ollama.com/library/qwen3.6) | tag list | primary | medium |
| Google's approximate load memory at Q4_0: E2B 2.9 GB, E4B 4.5 GB, 12B 6.7 GB, 26B A4B 14.4 GB. Includes about 20% overhead, excludes the KV cache. | [Gemma 4 page](https://gemma.ai/models/gemma-4/) (redirect target of ai.google.dev/gemma/docs/core; footer says Google DeepMind) | Table 1 and notes | primary | medium |
| Google released Gemma 4 QAT Q4_0 checkpoints (June 5, 2026) and says QAT gives higher quality than standard post-training quantization. | [Google blog](https://blog.google/innovation-and-ai/technology/developers-tools/quantization-aware-training-gemma-4/) | body | primary (vendor claim) | medium |

## Claims: speed

| claim | source | where in the source | grade | confidence |
|---|---|---|---|---|
| RTX 2080 Ti, deepseek-r1:14b under Ollama: 45.06 tok/s (41.23 on a second host). Quantization and context not stated on the page. | [geerlingguy/ai-benchmarks](https://github.com/geerlingguy/ai-benchmarks/blob/main/README.md) | results table | secondary | medium |
| RTX 3060 12 GB, same harness: deepseek-r1:14b 29.77 tok/s; gpt-oss 20b 83.96; llama3.2:3b 122.85. Quantization not stated. | same | results table | secondary | medium for 14B, low for 20B (see Contradictions) |
| RTX 3060, Ollama, fully on GPU: Llama 3 8B Q4_0 50.3 tok/s; Qwen2.5-Coder 14B Q4_K_M 28.5 tok/s using 10.4 GB. | [llamaperf RTX 3060](https://llamaperf.com/gpu/rtx-3060) | report list | weak | low to medium (14B agrees with geerlingguy) |
| RTX 3060, Ollama, gpt-oss 20B split between GPU and system RAM: 6.5 tok/s. | same | report list | weak | low |
| RTX 3070 8 GB: Llama 3 8B Q4_K_M 70.9 tok/s at 1,024 context; Gemma 4 12B 12.8 tok/s (quantization and offload not stated, a third-party CUDA app, not Ollama). | [llamaperf RTX 3070](https://llamaperf.com/gpu/rtx-3070) | rows 1 and 18 | weak | low |

No opened source gave a measured speed for `qwen3.5:9b`, `gemma4:e4b` or `gemma4:12b-it-qat` under Ollama on any of these cards with settings stated.

## Claims: model quality

| claim | source | where in the source | grade | confidence |
|---|---|---|---|---|
| Multi-turn, multi-constraint instruction following (ComplexIF), thinking off, temperature 0. Rubric task-level / verifiable task-level: Gemma 4 12B 61.8 / 23.5; Qwen3.5 9B 56.8 / 15.8; Qwen3.5 4B 53.0 / 14.8. Gemma 4 E4B and Gemma 3 4B were not seen in the results. | [ComplexIF, arXiv 2611.29775](https://arxiv.org/html/2611.29775) | appendix Tables 4, 7, 8 | primary (independent of the model vendors, preprint) | medium |
| With thinking on and greedy decoding, Qwen3.5 9B fell into repetition loops on 907 of 1,245 tasks; recommended sampling (presence penalty) reduced this to about 2%. | same (seen only in a search-result summary of the paper) | not located | primary paper, unverified | low: verify before use |
| Qwen3.5-9B card: IFEval 91.5, IFBench 64.5, MultiChallenge (multi-turn) 54.5. Thinking is on by default. Apache 2.0. | [Qwen3.5-9B card](https://huggingface.co/Qwen/Qwen3.5-9B) | benchmark table, usage | primary (vendor self-report) | medium |
| Gemma 4 12B card: 11.95B parameters, 256K context, Apache 2.0, native system role. Tau2 69.0 vs E4B 42.2 and E2B 24.5; MMLU Pro 77.2 vs 69.4 vs 60.0. No instruction-following or multi-turn benchmark on the card. | [gemma-4-12B-it card](https://huggingface.co/google/gemma-4-12B-it) | benchmark table | primary (vendor self-report) | high for the gap between sizes as reported |
| Gemma 4 12B's thinking can be left off (thinking is enabled by a `<\|think\|>` token in the system prompt). | same | thinking section | primary | medium |

## Claims: sharing the GPU with a game

| claim | source | where in the source | grade | confidence |
|---|---|---|---|---|
| No NVIDIA documentation page could be opened. The support article "System Memory Fallback for Stable Diffusion" (a_id 5490) returned HTTP 403. A search summary says it describes a driver 536.40 change letting applications use shared memory when VRAM runs out, and a per-program "CUDA - Sysmem Fallback Policy: Prefer No Sysmem Fallback" setting. Not verified from the page. | [NVIDIA support 5490](https://nvidia.custhelp.com/app/answers/detail/a_id/5490/~/system-memory-fallback-for-stable-diffusion) | search summary only | not usable as evidence | low |
| How much VRAM a game leaves free on an 8 to 11 GB card: no measured figure was obtained from an opened page. | (none) | | | |

Design inference (mine, not sourced): an 8 GB card cannot hold a 7.2 GB model file plus KV cache alongside a running game. So on 8 GB, the 12B class would be split onto CPU or spill into shared memory. On the 11 GB reference card, 12B at 7.2 GB leaves under 4 GB for the game, context and everything else. This should be tested with `ollama ps` while the game runs.

## Claims: player hardware (Steam Hardware Survey, November 2026)

| claim | source | where in the source | grade | confidence |
|---|---|---|---|---|
| Most common VRAM is 8 GB (35.01%), then 12 GB (20.81%), 16 GB (17.07%), 6 GB (7.11%), 4 GB (5.62%). 11 GB is 0.72%. | [Steam survey](https://store.steampowered.com/hwsurvey) | VRAM section | primary | high |
| By my addition of the listed rows, about 55% have 8 GB or less (1.81+1.29+0.64+2.71+0.73+5.62+7.11+35.01 = 54.9%). | same | VRAM section | primary plus arithmetic | medium (the small "128 MB" and "512 MB" rows are probably integrated or misdetected) |
| System RAM: 16 GB 41.39%, 32 GB 37.38%, 8 GB 7.26%. | same | RAM section | primary | high |

## Reading for the sub-question

1. Candidates that may fit: `qwen3.5:9b` (6.6 GB) and `gemma4:12b-it-qat` (7.2 GB) on the 11 GB card; `gemma4:e4b-it-qat` (6.1 GB) or `qwen3.5:4b` (3.3 GB) for 8 GB cards. `gemma4:e4b` is not small in bytes: it is nearly the size of the 9B Qwen.
2. On the one independent multi-turn test found, Gemma 4 12B beats Qwen3.5 9B. The test is not a game-coaching test.
3. Cheap settings to try: thinking off, q8_0 KV cache with Flash Attention, a fixed modest `num_ctx`, one parallel slot, longer keep-alive.

## Gaps

- No NVIDIA primary text on sysmem fallback or its speed cost (the support site refused the fetch).
- No measured free VRAM with a game running. TechPowerUp and TechSpot refused fetches; the PC Gamer pages opened truncated before the VRAM figures.
- No official Ollama text found explaining layer-by-layer offload, the free-VRAM estimate, or the speed penalty of a split. `docs/gpu.mdx` and the Modelfile page do not mention `num_gpu`.
- No measured tok/s with stated settings for the specific candidate models, and none for 20 to 30B on an 8 GB card under Ollama.
- No measurement of time to first token, which matters for a spoken answer within a few seconds.
- No quality score for Gemma 4 E4B or Gemma 3 4B on the multi-turn benchmark.
- Whether an official Qwen4 model under 14B exists: a search found none (only 35B-A3B and community builds), but this was not confirmed on the Qwen organization page.
- Newer releases were not surveyed exhaustively (the Ollama newest list shows other families, for example Granite, Mistral 5, that were not evaluated).

## Contradictions found

- Default context: the Ollama FAQ says 4096 tokens, the context-length page says it depends on VRAM (4k below 24 GiB, consistent for this hardware), and the Modelfile page says `num_ctx` default is 2048.
- gpt-oss 20B on a 3060 12 GB: 83.96 tok/s (geerlingguy) against 6.5 tok/s split between GPU and RAM (llamaperf). Possibly different settings or versions; neither states enough to reconcile.
- Gemma 4 12B size: Google's table says 6.7 GB at Q4_0 including overhead, while the Ollama QAT download is 7.2 GB and Q4_K_M is 8.0 GB. Image and audio support and different formats may explain it (not verified). Plan on the larger figure plus context.
