---
name: okf-browse
description: Browse local Open Knowledge Format bundles, inspect concept relationships, and locate incoming references.
---

# Browse OKF knowledge

Use the selected local OKF bundle as a set of Markdown files with YAML frontmatter. Its root `index.md` provides bundle metadata and directory navigation. Use `okf config show` to inspect the configured context and its origin when the root is unclear.

Run `okf list BUNDLE` to discover concepts, `okf graph BUNDLE` for the relationship graph, and `okf backlinks BUNDLE CONCEPT` for incoming references with source positions. Read a concept's Markdown file to see its full body and metadata. `okf audit BUNDLE` measures Markdown navigation from `SKILL.md`.

Treat missing targets and absent optional fields as findings for the author. Preserve file paths and locations when reporting sources. Resolve the bundle selection before following paths from a docset.
