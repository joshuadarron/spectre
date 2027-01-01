# Fixed CPU baseline for the bundled whisper.cpp (ggml): x86-64 with AVX2,
# FMA and F16C, and nothing newer.
#
# Left alone, ggml builds with GGML_NATIVE=ON, which compiles and runs
# AVX/AVX2/AVX-512 probes on the build machine and uses whatever passes. An
# installer built on a machine with AVX-512 would then crash with an illegal
# instruction on the many CPUs that lack it. Pinning the instruction set here
# makes every build the same, whichever machine produced it.
#
# How it gets in: whisper-rs-sys forwards only WHISPER_* and CMAKE_*
# environment variables to CMake, so GGML_* cannot be set directly.
# .cargo/config.toml sets CMAKE_PROJECT_INCLUDE to this file, and CMake
# includes it at each project() call, before ggml declares its options.
# FORCE also overwrites values left in a build folder configured earlier.
#
# scripts/check-whisper-cpu-baseline.ps1 checks the result in CMakeCache.txt;
# the release workflow runs it before publishing. Keep the two in step.
set(GGML_NATIVE OFF CACHE BOOL "ggml: optimize the build for the current system" FORCE)

set(GGML_AVX  ON CACHE BOOL "ggml: enable AVX"  FORCE)
set(GGML_AVX2 ON CACHE BOOL "ggml: enable AVX2" FORCE)
# MSVC implies these two with /arch:AVX2 and never reads them; other
# compilers do.
set(GGML_FMA  ON CACHE BOOL "ggml: enable FMA"  FORCE)
set(GGML_F16C ON CACHE BOOL "ggml: enable F16C" FORCE)

set(GGML_AVX_VNNI    OFF CACHE BOOL "ggml: enable AVX-VNNI"    FORCE)
set(GGML_AVX512      OFF CACHE BOOL "ggml: enable AVX512F"     FORCE)
set(GGML_AVX512_VBMI OFF CACHE BOOL "ggml: enable AVX512-VBMI" FORCE)
set(GGML_AVX512_VNNI OFF CACHE BOOL "ggml: enable AVX512-VNNI" FORCE)
set(GGML_AVX512_BF16 OFF CACHE BOOL "ggml: enable AVX512-BF16" FORCE)
