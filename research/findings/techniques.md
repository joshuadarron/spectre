# Speed cost of running a model larger than VRAM or RAM

Researched 2026-12-30. Usable floor assumed: about 10 tokens per second (tok/s) with a short time to first token (TTFT). Rows marked "my arithmetic" or "my reading" are inferences, not measurements. None of the measurements below was taken with a game running.

## Short answer

- Disk streaming (AirLLM) is seconds per token. It fails the floor by about two orders of magnitude.
- Paging weights from SSD when the model exceeds RAM mostly gives well under 5 tok/s on PC hardware.
- Partial GPU offload into system RAM is the only class with PC measurements above 10 tok/s: mixture-of-experts (MoE) models with a small overflow, or a dense model with nearly all layers on the GPU.
- Peer inference sends data to other machines, or is Mac-first and does not target ordinary Windows PCs.

## Claims

| claim | source (title and URL) | where in the source | source grade | confidence |
|---|---|---|---|---|
| **1. Layer by layer from disk** | | | | |
| AirLLM says every new token streams all layers from disk, "so a reply can take a while". It gives no tok/s figure on the page. | AirLLM README, https://github.com/lyogavin/airllm | speed note and feature list | primary | high |
| AirLLM claims compression gives "up to 3x" faster inference (project claim, method not shown on the page). | same | compression section, changelog 2023/12/01 | primary (claim) | low |
| A user measured Qwen2.5-32B-Instruct on a GB10 machine at 13.3 s/token uncompressed, 50.5 s/token with 8-bit and 106.7 s/token with 4-bit (10 tokens). No maintainer reply seen. | AirLLM issue #330, https://github.com/lyogavin/airllm/issues/330 | opening post table (Aug 2026) | secondary (user report, one machine) | medium |
| A user measured Qwen2.5-3B-Instruct (apparently fp16, about 6 GB) on an RTX 5060 Ti 16 GB, Windows 11, NVMe: 4 tokens in 114.5 s, or 28.6 s/token. This model fits that GPU many times over, so the run may reflect a bug or platform problem, not the normal cost. | AirLLM issue #364, https://github.com/lyogavin/airllm/issues/364 | opening post | secondary | medium (that it was reported), low (as typical) |
| A commenter on the same issue got TinyLlama-1.1B at 32 tokens in 96.9 s (about 0.33 tok/s) on an M1 Pro 16 GB. | same | comment by another user | secondary | medium |
| **2. llama.cpp and Ollama partial GPU offload** | | | | |
| Ollama can split one model between GPU and system memory; `ollama ps` shows it, for example "48%/52% CPU/GPU". The FAQ text read gives no speed figure for a split. | Ollama FAQ, https://docs.ollama.com/faq | Processor column section | primary | high |
| llama.cpp server defaults to `--gpu-layers auto` and `--fit on` (adjusts unset arguments to fit device memory), and has `--cpu-moe` to keep MoE expert weights on the CPU. | llama.cpp server README, https://raw.githubusercontent.com/ggml-org/llama.cpp/master/tools/server/README.md | parameter tables | primary | high |
| Qwen2.5-32B-Instruct IQ4_XS, 65 layers, RTX 4060 Laptop 8 GB, Ryzen 7 7845HS, 32 GB DDR5, llama-bench b4850. Generation by GPU layers: 20 = 3.2, 30 = 5.1, 40 = 6.8, 50 = 9.1, 60 = 10.8 tok/s; 65 = out of memory. | "Running Qwen2.5-32B on RTX 4060 8GB", https://dev.to/plasmon_imp/running-qwen25-32b-on-rtx-4060-8gb-beating-m4-at-108-ts-with-llamacpp-11je | results table | secondary (pseudonymous author, method stated) | medium. Caveat: about 8 GB VRAM for 60 of 65 layers of a 32B model looks low for this quant; possible shared-memory spill. |
| Same test, prompt processing (512 tokens): 48 tok/s at 20 layers, 127 at 40, 231 at 60. | same | same table | secondary | medium |
| My arithmetic from the row above: a 1,000 token prompt would take about 4 s at 231 tok/s and about 21 s at 48 tok/s before the first word, if not cached. | derived | n/a | inference | medium |
| MoE case: Qwen3.6-35B-A3B IQ3_XXS (13.2 GB file), RTX 3060 12 GB, Xeon E5-2650 v4, 31 GB RAM. Expert layers on CPU: 25 = 22.9, 30 = 21.1, 35 = 19.7 tok/s (VRAM 7.1, 5.8, 4.5 GB). Without moving experts to CPU it ran out of memory (64k context). TTFT not reported. | "Running Qwen3.6 35B MoE on RTX 3060", https://jeanfbrito.github.io/posts/running-qwen3.6-35b-moe-rtx3060-ncmoe/ | results table (May 2026, updated Sep 2026) | secondary (named blog, settings stated) | medium |
| MoE case: Qwen3-30B-A3B Q4_K_M (18 GB), RTX 3060 12 GB, 16 GB RAM, experts on CPU: 9.3 tok/s. | moe-ssd-streaming-windows, https://github.com/tonbistudio/moe-ssd-streaming-windows | benchmark table | secondary | medium |
| **3. Model larger than RAM, paged from SSD** | | | | |
| llama.cpp memory-maps by default (`--load-mode auto`). The docs say turning mmap off means slower load but may reduce pageouts. No speed figure. | llama.cpp server README (URL above) | `--load-mode` | primary | high |
| GLM-4.5-Air Q4_K_M (73.5 GB), RTX 4080 16 GB, i7-8700K, 32 GB DDR4, NVMe, Windows: plain mmap 0.43 tok/s; best patched variant 0.75 tok/s; about 3.8 to 4.1 GB read from disk per token. | llama.cpp discussion #23324 "MoE offload to disk with on-demand paging", https://github.com/ggml-org/llama.cpp/discussions/23324 | contributor comment, Jul 2026 | secondary (user measurement in official repo) | medium |
| Qwen3-30B-A3B (f16 experts), M1 MacBook Air 16 GB, patched streaming: 1.4 to 1.5 tok/s at 0% cache hits, 3.5 to 4.1 at 88%, 4.5 at 100%. | same | contributor comment, Aug 2026 | secondary | medium |
| Qwen3-30B-A3B Q6_K reported at 13 tok/s on an M1 Pro 16 GB with the proof-of-concept paging patch. Share actually read from disk not stated. | same | update to opening post | secondary | low |
| Qwen3-30B-A3B Q8_0 (32 GB), RTX 3060 12 GB, 16 GB RAM, NVMe at an effective 1.5 GB/s: 2.5 to 4.3 tok/s with expert streaming. TTFT not reported. | moe-ssd-streaming-windows (URL above) | benchmark table | secondary | medium |
| DeepSeek V4-Flash UD-IQ1_S (82.5 GB), Ryzen 7 4800H, 16 GB RAM, Windows 11, 1,050 MB/s NVMe: stock llama.cpp mmap 0.2 tok/s; custom streaming reader 0.3 tok/s. | expert-stream, https://github.com/Heman10x-NGU/expert-stream | measured results | secondary | medium |
| **4. Distributed or peer inference** | | | | |
| Petals claims "up to 6 tokens/sec" for Llama 2 70B and about 4 for Falcon 180B (project claim). | Petals README, https://github.com/bigscience-workshop/petals | introduction | primary (claim) | low |
| Petals real internet test: BLOOM-176B at 0.83 sequential steps/s (128 tokens) and 0.79 (2048), so under 1 tok/s; 14 servers in Europe and North America, 100 to 1000 Mbit/s. | "Distributed Inference and Fine-tuning of Large Language Models Over The Internet", https://arxiv.org/html/2312.08361v1 | real-world experiment section | primary (authors' measurement) | high |
| Same paper, simulated networks, Llama 2 70B: 2.29 steps/s (1 Gbit/s, under 5 ms RTT) and 1.57 (100 Mbit/s, 100 ms). | same | benchmark tables | primary | medium |
| In Petals, data goes to other people's machines. README: "Your data will be processed with the help of other people in the public swarm"; it advises a private swarm for sensitive data. The paper says servers holding the first blocks could recover client inputs. | Petals README and paper (URLs above) | privacy note; security discussion | primary | high |
| exo claims up to 1.8x speedup on 2 devices and 3.2x on 4 (project claim; no tok/s in page text). Its app targets Apple silicon Macs; Linux runs on CPU only; Windows is not mentioned. | exo README, https://github.com/exo-explore/exo | features, platform sections | primary (claim) | medium |
| exo shares work across your own devices on the local network. The page does not state in words that prompts never leave the machine or network. A second device is also something a single-PC player does not have (my reading). | same | networking section | primary / inference | medium |
| **5. 2025 and 2026 techniques** | | | | |
| MoE expert offload (`--cpu-moe` and per-layer variants) is the change that matters on gaming PCs: only the active experts are computed on CPU, so a 30B to 35B MoE can reach about 9 to 23 tok/s on an RTX 3060 (rows above). It needs enough system RAM to hold the rest. | rows in section 2 | n/a | inference from secondary measurements | medium |
| Expert streaming from SSD is an active 2026 area (patches, hobby engines, preprints). The PC measurements opened run 0.2 to 4.3 tok/s. I found no technique that makes a model larger than RAM plus VRAM reach 10 tok/s on an ordinary gaming PC. | discussion #23324, expert-stream, moe-ssd-streaming-windows (URLs above) | as above | inference from secondary | medium |

## Gaps

- No measurement of any of these techniques with a game using the GPU and CPU at the same time.
- No TTFT measurement for any disk paging or MoE offload setup. Only the one dense-model prefill table allows an estimate.
- No partial offload sweep found for a 9B model on an 8 GB card with Ollama. The sweep above is a 32B model in llama.cpp.
- No official llama.cpp or Ollama document found that states how speed falls with the GPU share. The llama.cpp repository front page read had no statement on hybrid inference; only part of the server README was read.
- No AirLLM measurement of 70B with full method opened by me. Widely repeated 70B figures come from blogs that were not used.
- An InventiveHQ layer sweep appeared in search but returned HTTP 403, so none of its numbers are used.
- No exo tok/s figures in text form (the README shows images).
- FlashMoE, PagedMoE and APRO-MoE preprints (arXiv 2601.17063, 2611.03173, 2612.16084) surfaced in search but were not opened; no claim rests on them.
- The newest AirLLM README lists very large models (for example a 2.8T model) but gives no tok/s.

## Contradictions found

- AirLLM README claims compression speeds inference up to 3x; issue #330 measured 4-bit as 8x slower and 8-bit as 3.8x slower on a GB10 machine. A commenter traced a possible cause (compression disables prefetching) by reading code, not by reproducing.
- Petals abstract (v2 of https://arxiv.org/abs/2209.01188) says about 1 step/s for BLOOM-176B and the follow-up measured about 0.8 on the real internet, while the README advertises up to 6 tok/s for Llama 2 70B. Different models and conditions, and no real internet figure was found for the 70B claim.
- The first Petals paper argues that offloading is too slow for interactive use; 2026 MoE offload measurements reach about 20 tok/s for a 35B model. The older argument concerned dense 100B+ models.
- Paging a 30B MoE gives 13 tok/s on an M1 Pro 16 GB (one poster) but 1.4 to 4.5 tok/s on an M1 Air 16 GB and 2.5 to 4.3 on an RTX 3060 PC (other posters). Quantization, patch and cache state differ, so they are not directly comparable.
