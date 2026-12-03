#!/usr/bin/env python3
"""End-to-end timings for a generated standalone OKF bundle; requires Python 3."""
import argparse
import json
import math
import os
from pathlib import Path
import platform
import statistics
import subprocess
import sys
import tempfile
import time
import uuid


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--okf", type=Path, required=True, help="built okf executable")
    parser.add_argument("--concepts", type=int, default=100)
    parser.add_argument("--runs", type=int, default=3)
    parser.add_argument("--extensions-dir", type=Path, help="also benchmark Ladybug FTS")
    parser.add_argument("--model-dir", type=Path, help="also benchmark semantic search; requires extensions")
    args = parser.parse_args()
    if args.concepts < 2 or args.runs < 1:
        parser.error("--concepts must be at least 2 and --runs at least 1")
    if args.model_dir and not args.extensions_dir:
        parser.error("--model-dir requires --extensions-dir")
    binary = args.okf.expanduser().resolve(strict=True)
    extensions = args.extensions_dir.expanduser().resolve(strict=True) if args.extensions_dir else None
    model = args.model_dir.expanduser().resolve(strict=True) if args.model_dir else None
    samples = {}
    observed = []

    with tempfile.TemporaryDirectory(prefix="okf-bench-") as tmp:
        root = Path(tmp)
        home = root / "home"
        home.mkdir()
        env = os.environ.copy()
        env.update(HOME=str(home), XDG_CONFIG_HOME=str(home / ".config"),
                   XDG_CACHE_HOME=str(root / "cache"), GIT_CONFIG_NOSYSTEM="1")

        def run(label, *command, timed=True, accepted=(0,)):
            started = time.perf_counter_ns()
            result = subprocess.run([str(binary), *map(str, command)], cwd=root, env=env,
                                    stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
            elapsed = (time.perf_counter_ns() - started) / 1_000_000
            if result.returncode not in accepted:
                raise RuntimeError(f"{label}: exit {result.returncode}: {result.stderr.strip()}")
            if timed:
                samples.setdefault(label, []).append(elapsed)
            return result.stdout

        version = run("version", "version", timed=False).strip()
        for iteration in range(args.runs):
            # `index` also refreshes derived state. Keep that cache separate so
            # the graph timing below measures a genuinely cold graph build.
            env["XDG_CACHE_HOME"] = str(root / "index-cache" / str(iteration))
            bundle = root / f"bundle-{iteration}"
            run("init", "init", bundle, timed=False)
            concepts = bundle / "concepts"
            concepts.mkdir()
            for number in range(args.concepts):
                identity = uuid.uuid5(uuid.NAMESPACE_URL, f"https://okf-benchmark.invalid/{number}")
                previous = f"[previous](./{number - 1:06}.md)\n" if number else ""
                hub = "[hub](./000000.md)\n" if number > 1 else ""
                (concepts / f"{number:06}.md").write_text(
                    f'---\nid: "{identity}"\ntype: Table\ntitle: Document {number}\n'
                    f'tags: [benchmark]\n---\n\n# Document {number}\n\n'
                    f'Benchmark customer account record {number}.\n\n{previous}{hub}', encoding="utf-8")
            (bundle / "SKILL.md").write_text(
                f"# Navigation\n\n[Start](./concepts/{args.concepts - 1:06}.md)\n", encoding="utf-8")

            run("authored_index_initial", "index", bundle)
            env["XDG_CACHE_HOME"] = str(root / "graph-cache" / str(iteration))
            initial = json.loads(run("graph_cache_initial", "graph", bundle))
            updated_file = concepts / f"{args.concepts // 2:06}.md"
            with updated_file.open("a", encoding="utf-8") as out:
                out.write("\nUpdated customer account text.\n")
            updated = json.loads(run("graph_cache_one_file_update", "graph", bundle))
            backlinks = json.loads(run("backlinks", "backlinks", bundle, "concepts/000000.md"))
            # A long chain deliberately fails the audit's one-hop coverage rule.
            navigation = json.loads(run("navigation_audit", "audit", bundle, accepted=(0, 1)))
            literal = json.loads(run("literal_search", "search", bundle, "--text", "customer", "--limit", "10"))
            if not backlinks.get("data", {}).get("backlinks"):
                raise RuntimeError("backlinks returned no references in the generated graph")
            if literal.get("data", {}).get("total", 0) < args.concepts:
                raise RuntimeError("literal search did not find the generated documents")
            if navigation.get("data", {}).get("unreachable"):
                raise RuntimeError("navigation traversal could not reach the generated chain")
            if not initial.get("generation", {}).get("changed") or initial.get("generation", {}).get("parsed_documents", 0) < args.concepts:
                raise RuntimeError("initial graph operation did not build a cold cache")
            if updated.get("generation", {}).get("parsed_documents") != 1:
                raise RuntimeError("one-file graph update did not parse exactly one document")
            observed.append({"initial_generation": initial.get("generation"),
                             "updated_generation": updated.get("generation"),
                             "audit": {key: navigation.get("data", {}).get(key) for key in
                                       ("concept_count", "max_distance", "one_hop_coverage", "passed")}})

            def search(label, mode, *extra):
                data = json.loads(run(label, "search", bundle, mode, "customer", "--extensions-dir",
                                      extensions, *extra, "--limit", "10"))
                if data.get("data", {}).get("total", 0) < 1:
                    raise RuntimeError(f"{label} returned no results")

            if extensions:
                search("fts_initial", "--fts")
                search("fts_warm", "--fts")
                with updated_file.open("a", encoding="utf-8") as out:
                    out.write("\nFull-text customer update.\n")
                search("fts_one_file_update", "--fts")
            if model:
                search("semantic_initial", "--semantic", "--model-dir", model)
                search("semantic_warm", "--semantic", "--model-dir", model)
                with updated_file.open("a", encoding="utf-8") as out:
                    out.write("\nSemantic customer update.\n")
                search("semantic_one_file_update", "--semantic", "--model-dir", model)

    def summarize(values):
        ordered = sorted(values)
        return {"samples_ms": values, "median_ms": statistics.median(values),
                "p95_ms": ordered[math.ceil(0.95 * len(ordered)) - 1]}

    report = {"schema": "okf.benchmark.v1", "version": version, "platform": platform.platform(),
              "python": platform.python_version(), "concepts": args.concepts, "runs": args.runs,
              "timings": {key: summarize(value) for key, value in samples.items()},
              "observations": observed}
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    try:
        main()
    except (OSError, RuntimeError, json.JSONDecodeError) as error:
        print(f"benchmark failed: {error}", file=sys.stderr)
        sys.exit(1)
