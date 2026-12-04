#!/usr/bin/env bash
set -euo pipefail

# This script runs in a disposable checkout with a release-app credential.
git fetch origin main --tags
git switch --detach origin/main
saved=$(mktemp -d)
git worktree add --quiet --detach "$saved/source" origin/main
cleanup() {
  git worktree remove --force "$saved/source"
  rm -rf "$saved"
}
trap cleanup EXIT
(cd "$saved/source" && release-plz update --no-changelog)
version=$(python3 -c 'import sys,tomllib; print(tomllib.load(open(sys.argv[1], "rb"))["workspace"]["package"]["version"])' "$saved/source/Cargo.toml")
if [[ ! "$version" =~ ^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]]; then
  echo "Invalid release version: $version" >&2
  exit 1
fi
if git rev-parse --verify "refs/tags/v$version" >/dev/null 2>&1; then
  if git diff --quiet "refs/tags/v$version" origin/main; then
    echo "No changes since v$version; no candidate needed"
    exit 0
  fi
  # release-plz deliberately skips releases when only non-package files change.
  # A merged release-triggering PR still needs a candidate; use a patch bump.
  previous=$version
  version=$(python3 -c 'import sys; a,b,c=map(int,sys.argv[1].split(".")); print(f"{a}.{b}.{c+1}")' "$previous")
  if git rev-parse --verify "refs/tags/v$version" >/dev/null 2>&1; then
    echo "Stable tag v$version already exists" >&2
    exit 1
  fi
  (cd "$saved/source" && python3 scripts/release/bump-workspace.py "$previous" "$version")
fi

branch="rc/v$version"
for file in Cargo.toml Cargo.lock crates/*/Cargo.toml; do
  mkdir -p "$saved/$(dirname "$file")"
  cp "$saved/source/$file" "$saved/$file"
done
(cd "$saved/source" && git-cliff --config cliff.toml --tag "v$version" --output "$saved/CHANGELOG.md")

# Fetching the existing branch permits retry without force-pushing or losing
# changes. Merge main into the candidate so that the resulting tree is tested.
if git ls-remote --exit-code --heads origin "$branch" >/dev/null; then
  git fetch origin "+refs/heads/$branch:refs/remotes/origin/$branch"
  git switch --detach "refs/remotes/origin/$branch"
  git -c user.name='x-repo-auth[bot]' -c user.email='2608951+x-repo-auth[bot]@users.noreply.github.com' merge --no-edit origin/main
else
  git switch --detach origin/main
fi
for file in Cargo.toml Cargo.lock crates/*/Cargo.toml; do
  cp "$saved/$file" "$file"
done
cp "$saved/CHANGELOG.md" CHANGELOG.md
git add Cargo.toml Cargo.lock crates/*/Cargo.toml CHANGELOG.md
if ! git diff --cached --quiet; then
  git -c user.name='x-repo-auth[bot]' -c user.email='2608951+x-repo-auth[bot]@users.noreply.github.com' commit -m "chore: prepare v$version"
fi
candidate=$(git rev-parse HEAD)
git push origin "HEAD:refs/heads/$branch"

if ! gh pr view "$branch" --json state --jq '.state == "OPEN"' 2>/dev/null | grep -qx true; then
  gh pr create --base main --head "$branch" --title "Release v$version" --body "Release candidate for v$version."
fi
number=1
release_exists=false
while git rev-parse --verify "refs/tags/v$version-rc.$number" >/dev/null 2>&1; do
  tagged=$(git rev-parse "refs/tags/v$version-rc.$number^{}")
  if [[ "$tagged" == "$candidate" ]]; then
    if gh release view "v$version-rc.$number" >/dev/null 2>&1; then
      release_exists=true
    fi
    break
  fi
  number=$((number + 1))
done
if [[ "$release_exists" == false ]]; then
  gh release create "v$version-rc.$number" --target "$candidate" --prerelease --title "v$version-rc.$number" --notes-file "$saved/CHANGELOG.md"
fi

# Supersede only other candidates opened by this app in the same repository.
gh pr list --base main --state open --json number,headRefName,headRepositoryOwner,author > "$saved/open-prs.json"
python3 -c 'import json,os,sys; branch=sys.argv[1]; owner=os.environ["GITHUB_REPOSITORY"].split("/",1)[0].lower(); [print(p["number"]) for p in json.load(sys.stdin) if p["headRefName"].startswith("rc/") and p["headRefName"] != branch and p["author"]["login"] == "app/x-repo-auth" and p["headRepositoryOwner"]["login"].lower() == owner]' "$branch" < "$saved/open-prs.json" > "$saved/old-prs"
while IFS= read -r old_pr; do
  [[ "$old_pr" =~ ^[1-9][0-9]*$ ]] || exit 1
  gh pr close "$old_pr"
done < "$saved/old-prs"

# The candidate tag must exist before auto-merge can start verification.
gh pr merge "$branch" --auto --merge --match-head-commit "$candidate"
