# OpenLore server snapshots

`okf lore pull --server https://lore.example.com --store git/github.com/team/repo`
reads the OpenLore docstore as the bearer-token identity in
`OKF_OPENLORE_TOKEN`. The server's identity and filtered manifest are checked,
all returned files are retrieved and checked against their SHA-256 and size,
and the identity and visible manifest are rechecked before any output. The
JSON report lists the authorized files; `--file docs/example.md` writes one
file's bytes to stdout, and `--graph` analyzes the authorized store root as a
temporary OKF bundle. JSON output is limited to 64 MiB. `--api-path` selects
an OpenLore JSON API prefix (default `api`).

The pull is ephemeral and does not install a cached snapshot, retain tokens,
or create a reusable authorization grant. A fresh server request is required
for each invocation. `--graph` analyzes the store root and does not apply local
`lore.json` projections. The server is
the authority on identity and readable files: this command does not interpret
local role names or infer access from locally supplied identity labels. A grant
may change immediately after the final recheck, so the result is a point-in-time
view, not a revocable handle.

For an explicitly selected projected docset, graph, literal, full-text and
semantic search can also use a live server-authorized view:

```sh
okf --lore lore.json --lore-server https://lore.example.com graph /docs
okf --lore lore.json --lore-server https://lore.example.com search /docs --text billing
okf --lore lore.json --lore-server https://lore.example.com search /docs --fts billing --extensions-dir ~/.local/share/okf/extensions
okf --lore lore.json --lore-server https://lore.example.com search /docs --semantic 'billing status' --extensions-dir ~/.local/share/okf/extensions --model-dir ~/.local/share/okf/all-MiniLM-L6-v2
okf --lore lore.json --lore-server https://lore.example.com serve /docs
```

Set `OKF_OPENLORE_TOKEN` to a server-issued bearer token. `--lore-api-path`
overrides the API prefix. This mode requires exactly one canonical projection
root and a `git/...` store. The local manifest supplies the proposed path,
projection, filters and nested boundaries; its identity and role labels never
grant authority. The server must list that exact docset and root as accessible.
Every included file is then checked through the server's scoped filesystem
with `sha256sum` against the captured authenticated snapshot. The store owner
can see a wider raw docstore manifest, so store ownership alone never grants a
projected view. A hidden nested boundary is excluded even if the store manifest
contains its files.

The command rechecks the identity, server source view, accessible-docset table,
and scoped file hashes before writing output. Any revocation, change, timeout,
or malformed response aborts without output. This is a point-in-time check and
cannot retract bytes already returned. Each invocation uses several requests
and hashes every selected file again; large docsets can be slow. Snapshot bytes,
the parsed graph and output buffer are held in memory and no derived graph or
search index is written by this mode; the OS may still swap process memory.
Full-text and vector search build their Ladybug indexes in memory, with no
persisted documents, graph or embeddings. A temporary private directory holds
only checksum-verified copies of the public extension binaries and is removed
afterward. Extensions and model assets must already be installed; these commands
do not download them. FTS ranks by BM25. Unfiltered semantic search uses an
approximate vector index with a 1,000-candidate window; filtered semantic search
scores every eligible concept by exact cosine distance before pagination.
Filters, limits and pagination match local search. Authorization and file
hashes are checked again immediately before the output is written.
The loopback browser holds only the captured scoped graph and Markdown in memory.
Each authenticated API request rechecks the live view both before and after
preparing its response; a failed check returns HTTP 503 without that response's
captured data. Restart the browser to load a new snapshot. It cannot retract
data already delivered to a client.

`--all`, TUI and unsupported commands fail closed. Roots, names, and selected paths
must use ASCII letters, digits, `/`, `.`, `_`, or `-`, with no hidden or
traversal components. Aliases and other paths are rejected. The server's
docset table is human-readable, so unexpected or ambiguous formats fail closed.
The server does not expose a versioned per-projection configuration through
these endpoints. A server-side mapping or filter change that leaves the observed
store view, docset table and selected file hashes unchanged is not detectable;
the result can therefore omit newly visible paths. Each returned file is checked
against the server's current scoped filesystem, but identical observations do
not prove the server's projection configuration is identical.

`okf lore push --server https://lore.example.com --store git/github.com/team/repo --source ./source --dry-run`
asks the server to prepare a dry-run manifest. The report includes added,
changed, removed, and missing blob counts. Remove `--dry-run` to explicitly
prepare the snapshot, upload only the hashes the server requests and commit it.
The server owns identity, permissions, store ownership and parent-conflict
checks. There is no automatic fetch, upload, retry, token refresh or projection
configuration. A push reads a captured copy of regular files using no-follow
file opens; hidden paths (including `.git`) and symlinks are omitted. Omitted
paths can be removed from a previously uploaded snapshot, so inspect the dry-run
counts before pushing. Files are not locked against concurrent in-place edits.

Both commands require HTTPS except for explicit loopback HTTP, invoke `curl`
without following redirects, pass the token through its stdin rather than its
arguments, and fail closed for missing or invalid authentication. OpenLore's
limits are enforced: 8 MiB per file, 128 MiB and 10,000 files per snapshot, and
4 MiB per manifest response. Pull response bytes and authorization probes are
held in memory; binary blob uploads use private temporary files. A crash or
forced termination may leave an upload temporary file behind.
Protocol shapes follow [OpenLore's docstore implementation](https://github.com/aakarim/OpenLore/tree/d59ebead6834ddda0e034d1b35ccb2313e53b0d5).

To run the contract test against an OpenLore source checkout and a built OKF
binary, run `scripts/test-openlore-contract.sh OPENLORE_CHECKOUT OKF_BINARY`.
It copies the checkout to a temporary directory and exercises a loopback server;
it does not change the original checkout or contact a configured remote server.
