# GEMM dispatch patches

`gemm-common` and `gemm-f16` are copies of the crates.io 0.19.0 releases from
[sarah-ek/gemm](https://github.com/sarah-ek/gemm), under MIT licenses preserved
in each directory. Their Cargo manifests are the normalized published manifests.
Source changes replace checks for FMA and AVX-512F in real, complex,
and half-precision matrix-multiplication dispatch with the corresponding
`V3::try_new()` and `V4::try_new()` checks. The vector kernels require every
feature in those types, not just FMA or AVX-512F; when the complete set is
unavailable, dispatch falls back to the next available kernel, including scalar.
The ARM64 half-precision assembly helpers also declare their `neon,fp16` target
features, so debug builds compile the instructions with the features required
by their runtime-guarded callers.

`cargo test -p rust-okf --test gemm_dispatch` runs real, complex and half
matrix multiplication. The test enables the optional V4 build, but exercising
the fallback requires an x86 runtime advertising FMA without all V3 features.
Recheck whether upstream fixes these guards when upgrading GEMM, and remove the
patch when an upstream release supplies equivalent behavior.
