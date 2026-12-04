# OKF

A Rust workspace for Open Knowledge Format tools and OpenLore interoperability.
The workspace is under active development.

Install or upgrade OKF using Homebrew:

```sh
brew install arustydev/tap/okf
brew upgrade okf
okf version
```

To run the workspace from source:

```sh
cargo run -p rust-okf -- init ./bundle
cargo run -p rust-okf -- init ./catalog --layout catalog
cargo run -p rust-okf -- config show
cargo run -p rust-okf -- graph ./bundle
cargo run -p rust-okf -- stats ./bundle
cargo run -p rust-okf -- audit ./bundle
cargo run -p rust-okf -- version
```

`okf-format` parses Markdown and YAML with source locations. `okf-engine`
provides layered configuration, OpenLore mount discovery, and graph operations.
`okf-store` maintains rebuildable Ladybug graph and search generations.
`okf index` refreshes the derived backlink graph after writing directory indexes.
`okf index --check` writes neither indexes nor a graph cache. If graph refresh
fails after index publication, the command reports that the indexes were written
and exits nonzero; retrying `okf index` rebuilds the derived state.

## Catalog and dependencies

`okf catalog [BUNDLE]` groups concepts by directory and includes metadata and
distinct incoming and outgoing concept degrees. Its timestamp is `generated.at`,
with the legacy `timestamp` fallback for v0.1, v0.2 and unversioned bundles.
`okf map [BUNDLE]` reports authored index bodies and synthesized directory
contents for standalone bundles. `okf schema [COMMAND]` prints the machine-readable
command grammar. These commands return versioned JSON.

`okf read TARGET`, `okf show TARGET`, `okf backlinks TARGET`, and
`okf deps TARGET` use the configured context. The existing two-positional forms,
such as `okf deps BUNDLE TARGET`, remain available. With no traversal flags,
`deps` preserves its existing `dependents` object keyed by source path, whose
values contain every direct reference occurrence. With `--transitive` or
`--depth N`, `dependents` is instead an array of concepts, each with its minimum
distance, a shortest witness chain of reference occurrences, and all occurrences
on the first step of that witness. Traversal follows incoming concept edges,
terminates on cycles, and excludes the queried concept itself.

`okf affected [BUNDLE] --base HEAD` compares a standalone bundle with a Git
commit and reports changed paths and reverse dependency witnesses from both
snapshots. The default base is `HEAD`. Unstaged filesystem moves are reported as
a deletion and an untracked addition; the working tree is not frozen during the
comparison, so avoid editing it until the command completes.

## Type-specific templates

Place an authored scaffold at `.okf/templates/<type>.template.md` inside a
bundle, for example `.okf/templates/Table.template.md`:

```markdown
---
type: Table
---

# Schema

Describe the table here.
```

`okf new tables/users --type Table` copies that scaffold to
`tables/users.md` in the configured bundle. Pass `--bundle PATH` to select a
bundle explicitly. Parent directories must already exist. Template filenames
use the exact type spelling, which must be a single filename component. The
frontmatter must contain the same `type` and must not contain an `id` or
`x-okf-id`; create a
unique ID for each concept afterward if your bundle uses IDs. Template contents
are copied literally, without placeholder substitution. The command validates
the document before writing, refuses to overwrite an existing target, and does
not follow symlinked template files or directories. The hidden template directory
is outside the OKF bundle, so the scaffolds do not appear as concepts. Secure
descriptor-relative creation is currently supported on Unix; other platforms
return an unsupported error without writing a file.

The Ladybug crate builds native C++ code or downloads a prebuilt library. On
macOS with Homebrew OpenSSL, use `OPENSSL_DIR=/opt/homebrew/opt/openssl@3` when
building. The workspace pins Ladybug 0.23.1 and exports executable symbols for
its dynamically loaded extensions. The workspace requires Rust 1.94: the pinned
`candle-core` 0.11.1 uses an x86-64 intrinsic that requires that version, even
though the same dependency compiles with Rust 1.90 on ARM64. See the
[build verification record](docs/build-verification.md) for target-specific
results and the native release workflow.

## Full-text and semantic search

The Ladybug 0.23.1 engine uses extension ABI 0.23.0. Run `okf extensions info`
to see the official URLs and SHA-256 checksums for your platform. Install the
verified extensions and model with an explicit download:

```sh
okf extensions install --download --destination ~/.local/share/okf/extensions --vector
okf model install --download --destination ~/.local/share/okf/all-MiniLM-L6-v2
okf search ./bundle --fts 'customer orders' --extensions-dir ~/.local/share/okf/extensions
```

The download command requires `curl` and verifies each artifact before copying
it. For an offline installation, use `--source` with a directory containing
previously downloaded artifacts. Omitting `--vector` installs just FTS. Search
never downloads extensions or models automatically.

Semantic search uses the pinned `sentence-transformers/all-MiniLM-L6-v2`
revision `1110a243fdf4706b3f48f1d95db1a4f5529b4d41`. Place that revision's
`config.json`, `tokenizer.json`, and `model.safetensors` in a local directory.
Their checksums are verified before CPU inference starts:

```sh
okf search ./bundle --semantic 'customer account' \
  --extensions-dir ~/.local/share/okf/extensions --model-dir ~/.local/share/okf/all-MiniLM-L6-v2
```

To reuse those locations, add them to `.okf.toml` at the workspace root. Paths
are resolved relative to the configuration file's workspace anchor.

```toml
[model]
path = "./all-MiniLM-L6-v2"
extensions_dir = "./extensions"
```

The model produces 384-dimensional, L2-normalized vectors. Search reuses
embeddings when the model revision, recipe, and document text are unchanged.
Graph and search databases are derived state under the user cache and can be
rebuilt from the bundle. A scoped lock serializes refreshes; unchanged documents
reuse their parsed representation and embeddings. Each completed generation is
published atomically, so interrupted builds leave the previous generation usable.
Filtered semantic queries rank eligible documents with exact cosine distance;
unfiltered queries use Ladybug's approximate vector index with a 1,000-candidate
window before pagination. Full-text and filtered semantic results are not subject
to that candidate window.

When an existing `index.md` is regenerated, its displaced inode is kept in a
hidden `.okf-index-backup-*` file. If an editor writes through a descriptor
opened before publication, those edits remain in that backup. A conflict detected
during publication reports the backup path for review.
Review and remove these backups when they are no longer needed. Automatic
recovery completes an interrupted publication, but will stop if authored files
were changed during recovery. Replacement of existing indexes requires atomic
file exchange, currently supported on macOS and Linux.

`okf config` opens the terminal configuration editor; `okf config show` prints
the effective settings and their origins. The editor currently changes the
context only and leaves other settings visible for inspection.

The [benchmark harness](scripts/README.md) measures initial and incremental
indexing, navigation, backlinks, and optional full-text and semantic search.

[Local Git projections](docs/projected-git-docsets.md) map OpenLore stores to
explicit local checkouts. The [codebase-wiki bridge](docs/codebase-wiki.md)
can generate a factual wiki and query source provenance and Git changes in
existing OKF or Roteiro bundles. [OpenLore access](docs/openlore-access.md)
describes local guest scoping; [server snapshots](docs/openlore-sync.md) covers
explicit authenticated pulls and pushes.
