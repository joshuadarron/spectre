# Draft answer (for verification)

Question: could a local voice coach app use colibri (https://github.com/JustVugg/colibri), or its approach, to run a larger open model on gaming PCs that cannot hold it?

## Answer

Not colibri itself, and not for typical players. The idea behind it does work in one narrow case: a 30 to 35B "mixture of experts" model with most of its weights in system RAM, on a PC with about 32 GB of RAM. Even there, the one comparable quality test shows that kind of model only tying a 12B model that fits on a graphics card by itself.

## Claims to verify

C1. Colibri is a local inference engine written in C that, for mixture-of-experts models, keeps the dense part in RAM or GPU memory and reads routed experts from disk on demand. Source: guide, https://github.com/JustVugg/colibri/blob/main/docs/guide.md

C2. The project's docs say that for dense models every weight is read for every token. Source: https://github.com/JustVugg/colibri/blob/main/docs/qwen36.md

C3. Repository facts: Apache 2.0 licence, created 2026-07-01, about 58,000 stars, about 7,900 commits, top contributor about 4,900 of them, latest release v2.5.0 on 2026-12-28. Source: GitHub API, https://api.github.com/repos/JustVugg/colibri (and /contributors, /releases)

C4. Colibri's guide gives Qwen4-35B-A3B at Q4 as a 37 GB download that will not start below 10 GB of RAM and runs as measured from 28 GB, while the README says "from 8 GB". Sources: README https://github.com/JustVugg/colibri and guide.

C5. Colibri's guide reports Qwen4-35B-A3B at 9.1 to 11.1 tokens per second on CPU and 10.2 to 11.7 with Vulkan on a laptop with an i5-10500H, 32 GB RAM and a GTX 1650 4 GB. Source: guide.

C6. Colibri's guide reports very large models at about 1 token per second or less on ordinary PCs: DeepSeek V4 Flash (284B) at 0.93 tokens per second with 32 GB RAM, GLM-5.2 (744B) at 0.05 to 0.1 on a 25 GB laptop. Source: guide.

C7. A user report in colibri issue 2211 measured Qwen3.6-35B-A3B on an i5-10500H, 32 GB, GTX 1650 Max-Q: 10.91 tokens per second on CPU with prompt reading at 46.2 tokens per second; with the CUDA tier 9.23 tokens per second and prompt reading at 14.2. Source: https://github.com/JustVugg/colibri/issues/2211

C8. Colibri issue 2189: on a 96 GB Windows PC, CPU only, colibri ran Qwen3.8-Flash-Next at 1.5 to 1.9 tokens per second against 8.6 to 10.1 for llama.cpp on the same file. Source: https://github.com/JustVugg/colibri/issues/2189

C9. Colibri issue 3651: on an RTX 2080 SUPER, v2.4.0 and v2.5.0 produce fluent answers that ignore the prompt with one Qwen3.6 format on CUDA; a fix was merged after v2.5.0. Source: https://github.com/JustVugg/colibri/issues/3651

C10. Colibri issue 3674: F-Secure flagged the v2.5.0 Windows installer; the installers are not signed. Source: https://github.com/JustVugg/colibri/issues/3674 and the README or release notes.

C11. Colibri offers an Ollama-compatible gateway (default port 11434, /api/chat) that replaces the Ollama server, and its embeddings endpoint returns 501. Source: https://github.com/JustVugg/colibri/blob/main/c/ollama_gateway.py

C12. With llama.cpp, Qwen3.6-35B-A3B IQ3_XXS (13.2 GB file) on an RTX 3060 12 GB with 31 GB RAM ran at 19.7 to 22.9 tokens per second with expert layers on the CPU, using 4.5 to 7.1 GB of VRAM. Source: https://jeanfbrito.github.io/posts/running-qwen3.6-35b-moe-rtx3060-ncmoe/

C13. With llama.cpp, Qwen3.6-35B-A3B Q4_K_S on a Ryzen 2600, 32 GB DDR4 and an RTX 2080 ran at about 31 tokens per second with all expert layers on the CPU. Source: https://lemmy.world/post/50066075

C14. Paging a model larger than RAM from SSD is slow on PCs: GLM-4.5-Air Q4_K_M (73.5 GB) on an RTX 4080 16 GB with 32 GB RAM ran at 0.43 tokens per second with plain memory mapping. Source: https://github.com/ggml-org/llama.cpp/discussions/23324

C15. Qwen3-30B-A3B Q8_0 (32 GB) on an RTX 3060 12 GB with 16 GB RAM, streaming experts from NVMe, ran at 2.5 to 4.3 tokens per second. Source: https://github.com/tonbistudio/moe-ssd-streaming-windows

C16. AirLLM: a user measured Qwen2.5-32B-Instruct at 13.3 seconds per token uncompressed. Source: https://github.com/lyogavin/airllm/issues/330

C17. Petals: BLOOM-176B measured at about 0.8 steps per second over the real internet, and the README says data is processed with the help of other people in the public swarm. Sources: https://arxiv.org/html/2312.08361v1 and https://github.com/bigscience-workshop/petals

C18. ComplexIF benchmark (multi-turn instruction following, thinking off), rubric task-level score: Qwen3.5 35B-A3B 61.8, Gemma 4 12B 61.8, Qwen3.5 9B 56.8, Qwen3.5 4B 53.0. Source: https://arxiv.org/html/2611.29775

C19. Ollama library download sizes: gemma4:12b-it-qat 7.2 GB, qwen3.5:9b (q4_K_M) 6.6 GB, qwen3.5:4b (q4_K_M) 3.3 GB. Sources: https://ollama.com/library/gemma4/tags and https://ollama.com/library/qwen3.5/tags

C20. Steam Hardware Survey, November 2026: 8 GB is the most common VRAM size at 35.01%; system RAM is 16 GB for 41.39% and 32 GB for 37.38%. Source: https://store.steampowered.com/hwsurvey

C21. Ollama FAQ: OLLAMA_KV_CACHE_TYPE q8_0 uses about half the memory of f16 for the context cache, and `ollama ps` shows the CPU/GPU split of a loaded model. Source: https://docs.ollama.com/faq

C22. llama.cpp's server has a `--cpu-moe` option that keeps mixture-of-experts weights on the CPU. Source: https://raw.githubusercontent.com/ggml-org/llama.cpp/master/tools/server/README.md

## Inferences (lead's own, not sourced; check the arithmetic only)

I1. At 46 tokens per second of prompt reading, a 1,000 token prompt takes about 22 seconds before the first word.
I2. The developer's RTX 2080 Ti is the same GPU generation (Turing) as the RTX 2080 SUPER in C9, so it may be affected.
I3. No source found measured any of this with a game running at the same time.
