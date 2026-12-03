# CLI benchmark

Build the binary first, then run this Python 3 harness from the workspace root:

```sh
cargo build --release -p rust-okf
python3 scripts/benchmark.py --okf target/release/okf --concepts 1000 --runs 10 > benchmark.json
```

To include full-text indexing and search, pass `--extensions-dir` pointing to
an installed, verified extension directory. To include semantic indexing and
search as well, add `--model-dir` pointing to the installed pinned model:

```sh
python3 scripts/benchmark.py --okf target/release/okf --concepts 100 --runs 3 \
  --extensions-dir "$HOME/.local/share/okf/extensions" \
  --model-dir "$HOME/.local/share/okf/all-MiniLM-L6-v2" > benchmark-search.json
```

Each run creates a fresh synthetic bundle with a concept chain, shared hub,
navigation page, and isolated home and cache in a temporary directory. It
removes those files afterwards. The report includes raw wall-clock samples,
medians and nearest-rank p95 in milliseconds, the executable's version, host
platform, and graph generation observations. Initial authored `index` and
initial Ladybug graph generation are separate timings. Incremental timings
change one document before invoking the same operation again. Backlinks and
the `SKILL.md` audit cover reverse lookup and directed navigation traversal;
literal, optional FTS, and optional semantic search cover the available search
paths. The generated long chain deliberately fails the audit's one-hop coverage
rule, but all its concepts must remain reachable. The script also checks that
the graph refresh reparses one document and that search returns results.

These are end-to-end process timings, including startup, filesystem scanning,
output serialization, model loading, and cache refresh where the CLI performs
them; they do not isolate database query execution. OS filesystem caches can
remain warm, and the synthetic documents and graph are not a production
workload. Use enough independent runs for useful percentiles (a single run's
p95 is just its one sample), record machine resources and build settings
separately, and compare runs on the same machine. Initial FTS and semantic
stages run after the graph-cache update and each search's warm and one-file
update stages reuse its own index. Downloads are never performed by this script.

The authored `index` operation refreshes its own derived graph as part of the
command. The harness then switches to a fresh, separate `XDG_CACHE_HOME` before
timing initial graph generation. The one-file graph update and subsequent
queries use that same graph cache. Each run gets fresh caches for both phases;
the operating system's filesystem caches may nevertheless be warm.
