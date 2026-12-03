#!/usr/bin/env bash
set -euo pipefail

: "${RELEASE_VERSION:?}" "${RELEASE_CANDIDATE:?}" "${RELEASE_COMMIT:?}" "${GITHUB_REPOSITORY:?}"
if [[ ! "$RELEASE_VERSION" =~ ^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]] || \
   [[ ! "$RELEASE_COMMIT" =~ ^[0-9a-f]{40}$ ]] || \
   [[ ! "$RELEASE_CANDIDATE" =~ ^v${RELEASE_VERSION//./\.}-rc\.[1-9][0-9]*$ ]]; then
  echo 'Invalid validated release parameters' >&2
  exit 1
fi
if [[ "$(git rev-parse HEAD)" != "$RELEASE_COMMIT" ]]; then
  echo 'The checkout does not match the validated release commit' >&2
  exit 1
fi
tag="v$RELEASE_VERSION"
file="okf-$RELEASE_VERSION.tar.gz"
temp=$(mktemp -d)
trap 'rm -rf "$temp"' EXIT
git archive --format=tar --prefix="okf-$RELEASE_VERSION/" "$RELEASE_COMMIT" | gzip -n > "$temp/$file"
git fetch origin --tags
if git rev-parse --verify "refs/tags/$tag" >/dev/null 2>&1; then
  [[ "$(git rev-parse "refs/tags/$tag^{}")" == "$RELEASE_COMMIT" ]] || { echo 'Stable tag points to a different commit' >&2; exit 1; }
else
  git -c tag.gpgSign=false tag "$tag" "$RELEASE_COMMIT"
  git push origin "refs/tags/$tag"
fi

release_tag=$RELEASE_CANDIDATE
if gh release view "$tag" >/dev/null 2>&1; then release_tag=$tag; fi
mkdir -p "$temp/existing"
if gh release download "$release_tag" --pattern "$file" --dir "$temp/existing" >/dev/null 2>&1; then
  cmp -s "$temp/$file" "$temp/existing/$file" || { echo 'Release asset conflicts with expected source archive' >&2; exit 1; }
else
  [[ "$release_tag" == "$RELEASE_CANDIDATE" ]] || { echo 'Stable release is missing its source archive' >&2; exit 1; }
  gh release upload "$release_tag" "$temp/$file" >/dev/null
fi
if [[ "$release_tag" == "$RELEASE_CANDIDATE" ]]; then
  id=$(gh api "repos/$GITHUB_REPOSITORY/releases/tags/$RELEASE_CANDIDATE" --jq .id)
  [[ "$id" =~ ^[1-9][0-9]*$ ]] || { echo 'Invalid release ID' >&2; exit 1; }
  gh api --method PATCH "repos/$GITHUB_REPOSITORY/releases/$id" -f tag_name="$tag" -f name="$tag" -F prerelease=false -f make_latest=true >/dev/null
fi
sha256sum "$temp/$file" | cut -d ' ' -f 1
