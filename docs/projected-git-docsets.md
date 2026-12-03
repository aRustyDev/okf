# Local Git projections

An OpenLore projection names a server-side docstore, not a repository URL.
OKF can inspect a local Git checkout for such a projection when the user
explicitly maps that store name to a checkout root:

```toml
[lore]
visible_docsets = ["payments-docs"]

[lore.git_stores]
"git/github.com/acme/payments" = "../payments"
```

In `lore.json`:

```json
{"docsets":{"payments-docs":{"projection":{"store":"git/github.com/acme/payments","subpath":"docs","include":["**/*.md"],"exclude":["private/**"]}}}}
```

```sh
okf --lore lore.json graph /payments-docs
okf --lore lore.json search /payments-docs --text payment
okf --lore lore.json serve /payments-docs
```

The mapping path is relative to the configuration provider's anchor and must
be a Git checkout root. The current working tree, including uncommitted and
untracked files, is read; this is not necessarily the snapshot synced to the
OpenLore server. OKF never clones, fetches, syncs, or writes to that checkout.
For policy-bearing manifests it applies the local guest read scope described in
[OpenLore access](openlore-access.md); it does not authenticate named identities
or enforce server authorization. Protect local config and the checkout with OS
permissions. Unmapped projections remain unavailable. Other store kinds remain
unsupported. Each mapped projection has one display path (defaulting to the
docset name), optional `subpath`, and optional `include` and `exclude` arrays.
Filters apply to paths relative to `subpath`; `*` and `?` match within a path
component and a whole `**` component matches zero or more components. Other
glob syntax is rejected rather than silently widening a view. Nested docset
ownership and aliases apply before filtering, and symlinks are never followed
inside the checkout.

On Unix, projected directories are enumerated and files opened relative to a
pinned checkout subdirectory descriptor with no-follow flags; a replaced mount
root or symlink swap causes the operation to fail. Projected access fails closed
on platforms without this support. These checks do not freeze a working tree or
make concurrent in-place file writes atomic. The existing direct filesystem
docset adapter has a separate trusted-local-writer boundary.

The loopback browser uses a captured, read-only scoped snapshot. It checks the
manifest, selected file inventory, effective lore settings, and checkout
mapping before each authenticated request. A change makes it return HTTP 503;
restart it to capture a fresh view. Hidden and excluded content is never placed
in the served snapshot. This is local visibility, not an OpenLore authorization
server, and the check is not an atomic lock on external editors.
