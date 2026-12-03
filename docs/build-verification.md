# Build verification

The workspace declares Rust 1.94 as its minimum. With the locked dependencies,
Rust 1.90 passes the macOS ARM64 tests but fails to compile the x86-64 target:
`candle-core` 0.11.1 calls `__cpuid_count` without an unsafe block, which is
accepted starting with Rust 1.94. See [Candle's upstream issue and proposed
fix](https://github.com/huggingface/candle/pull/4097). The lockfile and the
local GEMM patches must be included when checking the minimum.

The current release targets are Linux and macOS on ARM64 and x86-64. Windows
is not a supported release target: verified Ladybug extension artifacts and
the required atomic publication and secure projected-file operations are not
implemented there.

The following checks were run on 2026-12-03:

| Target | Compiler and environment | Result |
| --- | --- | --- |
| macOS ARM64 | Rust 1.94.0, native Apple Silicon | Release build, indexing, FTS and semantic-search smoke tests, and full workspace tests including loopback server passed. |
| macOS x86-64 | Rust 1.94.0 cross-build on Apple Silicon, Intel Ladybug 0.23.1 and OpenSSL 3.5.4 libraries | Release binary compiled and linked. It was not executed; Rosetta was unavailable. |
| Linux ARM64 | Rust 1.99.1 in a native ARM64 container | Release build, indexing, FTS and semantic-search smoke tests passed. |
| Linux x86-64 | Rust 1.100.1 in an emulated x86-64 container | Release build, indexing, FTS, semantic search and real/complex/half GEMM dispatch tests passed. |

The Linux x86-64 emulator advertises FMA without the full V3 SIMD feature set.
That exposed an upstream GEMM dispatch panic, corrected by the documented local
patches in [vendor/README.md](../vendor/README.md). Native Linux x86-64 and
Intel macOS execution are still useful release checks; emulation and
cross-compilation do not replace them. The local checks used the locked graph,
Ladybug 0.23.1, extension ABI 0.23.0, and the pinned MiniLM model.

The original Linux binaries above were built on Debian 13 with glibc 2.41;
their executables reference symbols up to `GLIBC_2.39` and do not run on stock
Debian 12. The current source was built and run on Debian 12 with Rust
1.94 and GCC 13 on ARM64 and emulated x86-64, including both verified Ladybug
extensions and semantic search. Those executables reference `GLIBC_2.34` and
`GLIBCXX_3.4.31`: stock Debian 12's GCC 12 C++ runtime cannot load them. The
test supplied GCC 13's `libstdc++.so.6` and `libgcc_s.so.1`; OpenSSL 3 remains
a dynamic system dependency. The default Debian 12 GCC 12 headers also lack
the C++20 `<format>` required to compile Ladybug. A distributable release needs
to provide or require a compatible C++ runtime and verify its libc baseline.

To reproduce a Debian 12 build on a host with Docker, replace `linux/arm64`
with `linux/amd64` for the other architecture:

```sh
docker build --platform linux/arm64 -f scripts/release/Dockerfile.bookworm \
  -t okf-bookworm-check .
docker run --rm --platform linux/arm64 -v "$PWD:/work:ro" -w /work \
  -e CARGO_HOME=/tmp/cargo -e CARGO_TARGET_DIR=/tmp/target \
  okf-bookworm-check cargo build --release --locked
```

The container image provides the newer C++ runtime; the command above checks
the build and does not package that runtime for a standalone distribution.

The manually triggered [release-target workflow](../.github/workflows/release-targets.yml)
runs release builds and the full native search test suite on GitHub-hosted
Linux and macOS ARM64 and x86-64 runners with Rust 1.94, plus Debian 12 builds
and extension smoke tests on both Linux architectures. It has been linted
locally but has not yet been run on GitHub. No Intel macOS host or self-hosted
runner was available for the native test; the current repository's remote
default branch does not yet contain this workflow. Publishing the source and
workflow and running the Intel job, including both extensions, remains the
native verification step.
