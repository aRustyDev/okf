#!/usr/bin/env bash
set -euo pipefail

: "${PR_HEAD_REF:?}" "${PR_HEAD_SHA:?}" "${PR_HEAD_REPOSITORY:?}" "${PR_AUTHOR:?}" "${MERGE_SHA:?}" "${GITHUB_REPOSITORY:?}" "${GITHUB_OUTPUT:?}"
if [[ "$PR_HEAD_REPOSITORY" != "$GITHUB_REPOSITORY" || "$PR_AUTHOR" != 'x-repo-auth[bot]' ]]; then
  echo 'The release PR must be created by the release app in this repository' >&2
  exit 1
fi
if [[ ! "$PR_HEAD_REF" =~ ^rc/v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]]; then
  echo 'Invalid release branch' >&2
  exit 1
fi
version="${PR_HEAD_REF#rc/v}"
actual_version=$(python3 -c 'import tomllib; print(tomllib.load(open("Cargo.toml", "rb"))["workspace"]["package"]["version"])')
if [[ "$actual_version" != "$version" ]]; then
  echo 'Release branch does not match the workspace version' >&2
  exit 1
fi
if [[ ! "$PR_HEAD_SHA" =~ ^[0-9a-f]{40}$ || ! "$MERGE_SHA" =~ ^[0-9a-f]{40}$ ]]; then
  echo 'Invalid commit ID' >&2
  exit 1
fi
if [[ "$(git rev-parse "$PR_HEAD_SHA^{tree}")" != "$(git rev-parse "$MERGE_SHA^{tree}")" ]]; then
  echo 'The merged tree differs from the release candidate' >&2
  exit 1
fi
candidate=''
while IFS= read -r tag; do
  if [[ "$tag" =~ ^v${version//./\.}-rc\.[1-9][0-9]*$ ]] && [[ "$(git rev-parse "$tag^{}")" == "$PR_HEAD_SHA" ]]; then
    candidate=$tag
  fi
done < <(git tag --list "v$version-rc.*" --sort=version:refname)
if [[ -z "$candidate" ]]; then
  echo 'No candidate tag points to the PR head' >&2
  exit 1
fi
if [[ "$(gh api "repos/$GITHUB_REPOSITORY/releases/tags/$candidate" --jq .prerelease 2>/dev/null || true)" != true ]]; then
  # A retry after promotion can proceed only when the stable tag and release
  # already identify this exact merged commit.
  stable="v$version"
  if [[ "$(git rev-parse "refs/tags/$stable^{}" 2>/dev/null || true)" != "$MERGE_SHA" ]] || \
     [[ "$(gh api "repos/$GITHUB_REPOSITORY/releases/tags/$stable" --jq .prerelease 2>/dev/null || true)" != false ]]; then
    echo 'No matching candidate or stable release exists' >&2
    exit 1
  fi
fi
printf 'version=%s\ncandidate=%s\ncommit=%s\n' "$version" "$candidate" "$MERGE_SHA" >> "$GITHUB_OUTPUT"
