# Verification of draft.md

All sources opened 2026-12-30. "Raw" means API output, raw file, or page HTML searched directly, with no model summary in between.

| Claim | Verdict | What the source actually says | How opened |
|---|---|---|---|
| C1 | VERIFIED | "The dense part (attention, shared experts, embeddings) stays in RAM. The routed experts stay on the disk and are read when the router asks for them"; a GPU "holds the hottest experts and the dense layers". "The engine is one C file per model family". | Raw |
| C2 | VERIFIED | "Every weight is read for every token, so speed is set by memory bandwidth, not by the disk." Said of the dense Qwen3.8-27B, not as a general rule. | Raw |
| C3 | VERIFIED | Apache-2.0; created 2026-07-01; 58,065 stars; 7,948 commits (main); top contributor 4,886; v2.5.0 published 2026-12-28. | Raw (API) |
| C4 | VERIFIED | Guide: UD-Q4_K_XL, 37 GB, RAM "10 / 28 GB" ("below the first the model does not start, from the second it runs as measured"). README: "from 8 GB". Not a contradiction: the README line covers all builds, and the guide lists the smaller IQ3_XXS build at 8 / 18 GB. | Raw |
| C5 | VERIFIED | "9.1-11.1 on the CPU, 10.2-11.7 with Vulkan on the 4 GB card (E)"; E is an i5-10500H laptop, 32 GB DDR4, GTX 1650 4 GB. | Raw |
| C6 | WRONG (summary wording; the quoted figures are right) | DeepSeek V4 Flash: "0.93 tok/s with 32 GB (Ryzen 7 5800X), 1.24 with 63 GB (Ryzen 9 5950X), CPU only; 1.5-1.6 with CUDA (RTX 5080, 32 GB, two NVMe)". GLM-5.2: "0.05-0.1 tok/s cold on a 25 GB laptop". So "about 1 or less" should be "about 1.6 or less", or be limited to CPU only at 32 GB. | Raw |
| C7 | VERIFIED | CPU 10.91 tok/s, prefill 46.2; auto tier 9.23, prefill 14.2. Dev build after v2.0.0, October 2026. Closed 2026-12-22 after the trunk probe was changed; no retest on v2.4.0 or later posted. | Raw (API) |
| C8 | VERIFIED | "1.5-1.9 tok/s, while llama.cpp does 8.6-10.1 on the same file"; 96 GB, Windows 11, `--gpu none`. Caveats: the maintainer got 9.0 to 9.4 tok/s on an i5-13500 with a similar quant (IQ2_XS) and said "something else is going on on your machine"; speed fixes were merged; closed for no follow-up, gap unexplained. | Raw (API) |
| C9 | VERIFIED | RTX 2080 SUPER, v2.5.0 and v2.4.0, native INT4-g64 checkpoint: "fluent text from a prompt it never saw". Fix #3652 merged to `dev` 2026-12-30, after v2.5.0 (2026-12-28). Workarounds: `COLI_CUDA_TC_F16=0`, `COLI_CUDA_CHAIN=0`, or Vulkan. | Raw (API) |
| C10 | VERIFIED | "F-Secure detected Drop.Win32.FakeProgSelfRun.11138744 in the official Colibri v2.5.0 Windows installer." README: "The installers are not signed yet". Maintainer calls it a false positive and expects signing "in the coming weeks". | Raw |
| C11 | VERIFIED | "The gateway owns the port (11434 by default)"; serves /api/chat; /api/embed and /api/embeddings return 501, "colibri serves no embedding model". | Raw |
| C12 | VERIFIED | 13.2 GB; RTX 3060 12 GB; 31 GB DDR4; 22.9 tok/s at 7.1 GB VRAM (-ncmoe 25), 21.1 at 5.8 GB (30), 19.7 at 4.5 GB (35). The experts of the first 25 to 35 layers are on the CPU, not of all layers. | Raw |
| C13 | VERIFIED | Ryzen 2600, 32 GB DDR4, RTX 2080, `--n-cpu-moe 99`: tg128 29.70 to 31.55 t/s; prompt reading 317 to 1,459 t/s depending on ubatch size. | Raw (API) |
| C14 | VERIFIED | In a comment, not the opening post: "baseline mmap (experts on CPU) 0.43"; RTX 4080 16GB, 32GB DDR4-2666, 73.5 GB file. The same comment reaches 0.75 with custom streaming. | Raw (GraphQL) |
| C15 | VERIFIED | "2.5-4.3 tokens/second"; Q8_0 32 GB; RTX 3060 12 GB, 16 GB RAM; SSD limited to 1.5 GB/s by its adapter. | Raw |
| C16 | VERIFIED | Mode "none": 13.3 s/token, 10 tokens, on an NVIDIA GB10 machine, not a gaming PC. 8bit 50.5, 4bit 106.7. | Raw (API) |
| C17 | VERIFIED | BLOOM-176B "Real-world setup": 0.83 (length 128) and 0.79 (length 2048) steps/s, 14 servers. README: "Your data will be processed with the help of other people in the public swarm." | Raw |
| C18 | VERIFIED | Rubric task-level pass rate, thinking off, mean of three judges: 61.8, 61.8, 56.8, 53.0. The tie is on the rubric split only: on the verifiable split Gemma 4 12B leads, 23.5 vs 20.1 (Qwen3.5 9B 15.8, 4B 14.8). | Raw |
| C19 | VERIFIED | gemma4:12b-it-qat 7.2GB; qwen3.5:9b-q4_K_M 6.6GB; qwen3.5:4b-q4_K_M 3.3GB. | Raw |
| C20 | VERIFIED | November 2026: VRAM 8 GB 35.01% (+8.09 points in the month); RAM 16 GB 41.39%, 32 GB 37.38%. | Raw |
| C21 | VERIFIED | q8_0 "uses approximately 1/2 the memory of `f16`"; `ollama ps` shows for example "48%/52% CPU/GPU". | Raw |
| C22 | VERIFIED | "`-cmoe, --cpu-moe`: keep all Mixture of Experts (MoE) weights in the CPU". | Raw |
| I1 | VERIFIED (arithmetic) | 1000 / 46 = 21.7 s; 1000 / 46.2 = 21.6 s. | Calculated |
| I2 | VERIFIED | Both Turing: 2080 Ti is TU102, 2080 Super is TU104 (Wikipedia, GeForce RTX 20 series). C9's maintainer ties the bug to sm_70 and sm_75. | Summarised (Wikipedia); raw (issue) |

Also relevant to the draft's Answer: "only tying a 12B model" holds for the rubric split of C18. On the verifiable split the 12B model is ahead by 3.4 points.
