# Colibri (JustVugg/colibri): what it is

Researched 2026-12-30. Nothing was cloned, installed or run. Source was skimmed, not audited.

## Short answer

Colibri is a real local inference engine (C, with Python for setup, launcher, converters and API gateway), not a router, proxy or compression tool. It belongs to the "expert offload / stream from SSD" family for mixture-of-experts (MoE) models: dense weights stay in fast memory, routed experts sit in VRAM, RAM or NVMe and are read when the router selects them. The benefit depends on MoE sparsity. Dense models read every weight for every token.

Links used below:
- R = README, https://github.com/JustVugg/colibri
- G = guide, https://github.com/JustVugg/colibri/blob/main/docs/guide.md
- Q = https://github.com/JustVugg/colibri/blob/main/docs/qwen36.md
- API = GitHub REST API for the repo, https://api.github.com/repos/JustVugg/colibri

## Claims

| claim | source (title and URL) | where in the source | source grade | confidence |
|---|---|---|---|---|
| For MoE models, keeps dense part in RAM/GPU and reads routed experts from disk on demand through a learned cache; placement changes speed, not weights or router decisions | G | "What colibri is, and why", "How it works" | primary | high |
| Code matches: per-expert `pread` from the model file, LRU expert cache with pinned set, `posix_fadvise(DONTNEED)`, optional O_DIRECT | https://github.com/JustVugg/colibri/blob/main/c/colibri.c | header comment; `expert_load_impl` near line 3516 and reads near 3720-3776 | primary | high |
| The Qwen3.6 engine does the same: `pread` on demand plus LRU expert cache | https://github.com/JustVugg/colibri/blob/main/c/qwen36.c | header line 14; LRU cache from line 1306 | primary | high |
| Dense models: "Every weight is read for every token, so speed is set by batched kernels" | Q | "The dense 27B" | primary | high |
| Dense Qwen3.8-27B Q4 (17.7 GB) on a smaller card: 3.9-4.2 tok/s at 12 GB with Vulkan (48 of 64 layers on GPU), 3.3 at 8 GB; the 2-bit file (7.2 GB) fits and gives 15.8-18.6 tok/s on 8 or 12 GB Vulkan | Q | "The dense 27B" | primary (project's own numbers) | medium |
| Also runs small dense models, including Qwen3.5 9B and 4B (Q4_K_M: RAM 7/9 GB and 5/7 GB); CPU decode 5.64-5.84 and 10.10-10.25 tok/s on i5-10500H, 32 GB | G | "Which model for my machine", machine E | primary (claim) | medium |
| Qwen4-35B-A3B "from 8 GB" (RAM plus VRAM to start). Guide: 37 GB download, RAM 10 / 28 GB (will not start below the first, runs as measured from the second) | R; G | R "Models"; G table and legend | primary | high that it is claimed |
| Qwen4-35B-A3B Q4: 9.1-11.1 tok/s CPU and 10.2-11.7 with Vulkan on a GTX 1650 4 GB (i5-10500H, 32 GB, NVMe) | G | table, machine E | primary (claim) | medium |
| Qwen4-35B-A3B Q4: 78-106 tok/s CUDA, 9.6-13 CPU (i5-13500, 62 GB, RTX PRO 4000 24 GB) | G | table, machine D | primary (claim) | medium |
| Qwen3.6-35B-A3B: 6.0 tok/s CPU, 9.9 Vulkan iGPU (Ryzen 7 PRO 8700GE, 61-64 GB); 30.0 CUDA (RTX 3070 8 GB, Threadripper 3945WX) | G | table, machines A and C | primary (claim) | medium |
| DeepSeek V4 Flash (284B, 167 GB): 0.93 tok/s with 32 GB (Ryzen 7 5800X); 1.5-1.6 with CUDA (RTX 5080, 32 GB, two NVMe) | G | "Large models" table | primary (claim) | medium |
| GLM-5.2 (744B, 429 GB): 0.05-0.1 tok/s cold on a 25 GB laptop; 1.83 on 128 GB Ryzen AI Max+ 395; 9.0-9.2 on 6x RTX 5090 | G | "Large models", "Benchmarks" | primary (claim) | medium |
| GLM-5.3-Flash (321B): about 20 s per token warm, 44 s cold (6 cores, 25 GB, ordinary disk). Kimi K3 (2.8T): about 9.4 s per token | G | "Which model" tables | primary (claim) | medium |
| Qwen3.8-Flash-Next IQ2_XS (80 GB): 55.8-56.6 tok/s CUDA on machine D (62 GB RAM plus 24 GB card, so most of the model is in memory) | G | table and benchmarks | primary (claim) | medium |
| Prompt reading can be very slow for large MoE: Mistral-Large-4 240 tokens in 66-82 s; several others 5-23 tok/s prompt with Vulkan | G | "Large models on the same machine" | primary (claim) | medium |
| A measurement method is published: `coli speedtest` (warm, median of 3, temperature 0, TTFT and decode separated), plus a benchmarking protocol with cache-state rules. Some tables state their own method (450-token prompt, 128-token answer, better of two runs) | https://github.com/JustVugg/colibri/blob/main/docs/benchmarking.md ; G | "The quick way", "Five rules"; "Three backends on one machine" | primary | high |
| Platforms: Windows, Linux, macOS. CPU only, CUDA, Vulkan 1.2, ROCm (Linux and Windows), SYCL (Linux), Metal. No GPU or CUDA required | R | "Hardware" | primary | high |
| Windows: setup.exe desktop app, PowerShell installer, per-model-family CUDA and ROCm engine zips in v2.5.0. Installers are unsigned | R; API releases | "Install"; release assets | primary | high |
| Dependencies: engine is C with no BLAS; Python runs setup, launcher, converters, API gateway (colibri ships its own). PyTorch is not a runtime dependency (inferred from that statement) | G; R | "How it works"; "Terminal" | primary | medium |
| Model formats: GGUF read as is (1 bit to BF16), its own int4 containers, some safetensors releases after conversion. It runs only supported architectures, one engine per family | R; G | "Models"; "From a GGUF" | primary | high |
| APIs: OpenAI (`/v1/chat/completions`, `/v1/completions`, `/v1/audio/transcriptions`) and Anthropic (`/v1/messages`) | https://github.com/JustVugg/colibri/blob/main/c/openai_server.py | endpoint lists around line 10276 and 11278-11374 | primary | high |
| Ollama-compatible API through `coli gateway` (default port 11434; `/api/chat`, `/api/generate`, `/api/tags`, `keep_alive`; embeddings return 501). It replaces the Ollama server, it does not plug into it. One model at a time | https://github.com/JustVugg/colibri/blob/main/c/ollama_gateway.py | module docstring; line 1612 | primary | high |
| Apache 2.0; copyright Vincenzo Fornaro (GitHub JustVugg). Model licences are separate | R; API users/JustVugg | "License" | primary | high |
| Created 2026-07-01 (six months old). 58,065 stars, 6,989 forks, 444 watchers. Last push 2026-12-31 UTC. About 7,948 commits; top contributor 4,886, next 321, 208, 179 | API repo, commits, contributors | metadata; pagination header | primary | high |
| 25 releases; v1.0.0 2026-07-19, latest v2.5.0 2026-12-28 | API releases | list | primary | high |
| 88 open issues (the API's 155 includes pull requests) | API search and repo | query `is:issue is:open` | primary | high |
| Recent open reports: antivirus detection on the Windows installer (#3674); Ollama gateway lacks Host/Origin check, so a web page could drive it via DNS rebinding or cross-site POST (#3615); gateway cuts an in-flight reply when another model is requested and reports "stop" (#3618); Windows START-HERE.bat fails to fetch engine (#3631); CUDA chain ignores prompt on RTX 2080 SUPER (#3651); GLM-5.3-Flash startup over 600 s on Windows (#3579) | https://github.com/JustVugg/colibri/issues | those issue numbers | primary (user reports, not reproduced) | high that reported; low that each is valid |
| Show HN post drew 937 points and 240 comments (2026-07-09); discussion centred on very low speed for GLM-5.2 and SSD reads | https://news.ycombinator.com/item?id=48842459 | thread, e.g. comments 48852349, 48857911 | weak (forum) | medium |

## Gaps

- No independent measurement with named hardware and method was found. The HN thread was keyword-filtered, not read in full. Reddit was not found by search and not checked. A Tom's Hardware article (https://www.tomshardware.com/tech-industry/artificial-intelligence/colibri-proof-of-concept-gains-frontier-level-1-5-tb-ai-model-novel-approach-runs-on-only-25gb-of-ram-and-shows-promise-for-local-ai-setups) did not render, so nothing is taken from it.
- Nothing found on speed or VRAM behaviour with a game running at the same time. A `--vram` budget option is mentioned in Q.
- No measurement on an 8 GB or 16 GB RAM machine for the 35B MoE models; the low-end laptop figure had 32 GB.
- Time to first token and model load time on consumer hardware were not collected.
- Whether the Windows prebuilt Vulkan engine covers all model families was not confirmed (asset list was truncated). The guide says the prebuilt one runs on CPU or Vulkan.
- Answer quality of the 1 to 3 bit files was not assessed.
- Test coverage and code quality were not audited. CI is claimed to check engines against reference implementations.

## Contradictions found

- README: "A model larger than your memory still runs" with a "from N GB" figure (8 GB for Qwen4-35B-A3B). Guide: the same model needs 10 GB to start and 28 GB to run as measured.
- README lists Qwen3.8-27B under "Fits a normal computer" from 10 GB, while the guide gives RAM 20 / 24 GB for the Q4 file (10 / 12 GB for the 2-bit file).
- Windows guide says START-HERE builds with MSYS2 or falls back to a prebuilt engine running CPU or Vulkan, while the README says nothing is compiled and release assets include CUDA engine zips. These may describe different install paths.
- qwen36.md once said Qwen3.6 did not stream experts; the page now says that was wrong for the CPU path (#1444). The GPU tier keeps a resident hot set.
