# Codebase wiki source provenance

`okf wiki generate --repo REPO --output NEW_BUNDLE` creates a deterministic OKF
v0.3 wiki from the repository's committed `HEAD`; `--rev REV` selects another
commit. It produces a `CodeFile` concept for each supported, tracked UTF-8 code
or documentation file, with its path, Git blob ID, byte size, line count, and a
commit-pinned source URL. The root `index.md` and `SKILL.md` link to each page.
The working tree, including unstaged and untracked files, is not read; Git
replacement objects are disabled to preserve the named commit's contents. Hidden
paths, unsupported extensions, symlinks, and binary or oversized files are
excluded. Generation is limited to 10,000 files, 2 MiB per file, and 100 MiB
total eligible source bytes. No source contents or AI-generated summaries are
embedded; these pages are factual file inventories, not symbol extraction or
a substitute for a semantic codebase model.

The remote defaults to `origin`; `--remote URL` overrides it. Source URLs use
GitHub's `/blob/` form by default; `--remote-style gitlab` uses `/-/blob/`.
Generation performs no clone, fetch, or network request. `--check` reports the
planned files without writing and returns status 1 if the destination is absent.
The parent directory must exist. A new bundle is staged and atomically published
without replacement on macOS or Linux; unsupported systems fail closed. An
existing bundle is accepted only when every expected generated file is exactly
the same. Extra authored files are left alone, and a modified or missing
generated file causes an error. Generate a changed revision into a new output
directory; the command never deletes or replaces an earlier wiki.

`okf wiki source PATH --repo REPO --bundle BUNDLE` maps a repository-relative
source path to concept documents that explicitly cite it in `resource` or
`sources[].resource`. A Roteiro-rendered OKF bundle can be used directly. The
report includes every matching occurrence and its source location, the source
commit claimed by a blob URL, and whether that commit equals the repository's
current HEAD. It also includes direct incoming concept references; pass
`--transitive` to include indirect dependents and shortest witness chains.
Those dependents are incoming Markdown links, not inferred code dependencies.
Roteiro renders incoming and outgoing relationships as links in both directions,
so its pages can produce apparent reverse edges and cycles in this report.

The Git `origin` is converted to the web root using Roteiro's conventions;
GitHub-style `/blob/<commit>/<path>` and GitLab-style
`/-/blob/<commit>/<path>` URLs are supported. Use `--remote URL` to select a
different remote. Unresolved bundle-root or relative paths from legacy codebase
wikis are also matched as repository-relative source paths; a path that resolves
to a file inside the bundle is never reinterpreted as a repository file. The
lookup reports claims, not proof of their accuracy. `at_head` compares commit
identifiers only; it does not establish that the working file is unmodified.

`okf wiki changed --repo REPO --bundle BUNDLE --base HEAD` compares a Git commit
to the worktree, reports tracked changes and untracked additions, and performs
the same lookup for both sides of a rename or deletion. An unstaged move appears
as a deletion and an untracked addition. `--base` accepts a commit-ish and
defaults to `HEAD`. The working tree and bundle are not frozen during the query.
The lookup uses the current wiki graph: it cannot recover a provenance claim
removed from or deleted with a wiki document since the base commit. An empty
result therefore does not establish that no earlier wiki document was affected.

The query commands return versioned `okf.wiki.v1` JSON and do not modify source
files or wiki pages. OpenLore selectors also apply to the selected bundle; its
derived graph cache may be refreshed. These operations do not run Roteiro,
extract code symbols, or invent relationships. Roteiro's own
`render okf` output is rebuilt by that tool and should not contain hand-authored
notes. Unmapped sources and a missing Git remote produce empty matches instead
of guessing. For a multi-repository wiki, select the repository and the remote
for the desired member.
