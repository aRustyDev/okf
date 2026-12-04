#!/usr/bin/env bash
set -euo pipefail
: "${RELEASE_VERSION:?}" "${SOURCE_SHA256:?}" "${INTEL_SHA256:?}" "${GITHUB_OUTPUT:?}"
if [[ ! "$RELEASE_VERSION" =~ ^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]] || [[ ! "$SOURCE_SHA256" =~ ^[0-9a-f]{64}$ ]] || [[ ! "$INTEL_SHA256" =~ ^[0-9a-f]{64}$ ]]; then
  echo 'Invalid version or checksum' >&2
  exit 1
fi
temp=$(mktemp -d)
trap 'rm -rf "$temp"' EXIT
gh pr list --repo aRustyDev/homebrew-tap --state open --limit 100 --json number,title,author,headRepositoryOwner,files > "$temp/prs.json"
number=$(python3 -c 'import json,sys; v=sys.argv[1]; found=[p["number"] for p in json.load(sys.stdin) if v in p["title"] and p["author"]["login"]=="app/x-repo-auth" and p["headRepositoryOwner"]["login"].lower()=="arustydev" and [f["path"] for f in p["files"]]==["Formula/o/okf.rb"]]; print(found[0] if len(found)==1 else "")' "$RELEASE_VERSION" < "$temp/prs.json")
[[ "$number" =~ ^[1-9][0-9]*$ ]] || { echo 'Expected exactly one app-owned OKF formula PR' >&2; exit 1; }
head=$(gh pr view "$number" --repo aRustyDev/homebrew-tap --json headRefOid --jq .headRefOid)
[[ "$head" =~ ^[0-9a-f]{40}$ ]] || { echo 'Invalid tap PR head' >&2; exit 1; }
gh api -H 'Accept: application/vnd.github.raw+json' "repos/aRustyDev/homebrew-tap/contents/Formula/o/okf.rb?ref=$head" > "$temp/formula"
grep -Fq "/okf-$RELEASE_VERSION.tar.gz" "$temp/formula"
grep -Fq "$SOURCE_SHA256" "$temp/formula"
grep -Fq "/okf-$RELEASE_VERSION-macos-x86_64.tar.gz" "$temp/formula"
grep -Fq "$INTEL_SHA256" "$temp/formula"

# Allow time for the tap's test-bot jobs to appear, then wait for them all.
deadline=$((SECONDS + 7200))
while (( SECONDS < deadline )); do
  status=0
  gh pr checks "$number" --repo aRustyDev/homebrew-tap --json name,bucket,link > "$temp/checks.json" || status=$?
  if (( status != 0 && status != 8 )); then
    sleep 15
    continue
  fi
  if python3 -c 'import json,sys; checks=json.load(sys.stdin); names=[c["name"] for c in checks]; expected=("test-bot-macos (macos-15-intel)","test-bot-macos (macos-26)","test-bot-linux"); sys.exit(0 if all(n in names for n in expected) else 1)' < "$temp/checks.json"; then
    gh pr checks "$number" --repo aRustyDev/homebrew-tap --watch --fail-fast --interval 30
    gh pr checks "$number" --repo aRustyDev/homebrew-tap --json name,bucket,link > "$temp/checks.json"
    python3 -c 'import json,sys; checks={c["name"]:c["bucket"] for c in json.load(sys.stdin)}; expected=("test-bot-macos (macos-15-intel)","test-bot-macos (macos-26)","test-bot-linux"); sys.exit(0 if all(checks.get(n)=="pass" for n in expected) else 1)' < "$temp/checks.json" || { echo 'Required tap test-bot jobs did not all pass' >&2; exit 1; }
    # test-bot can exit successfully after skipping a formula. Require the
    # bottle artifact from each exact workflow run, not merely green jobs.
    python3 -c 'import json,re,sys; checks={c["name"]:c for c in json.load(sys.stdin)}; expected={"test-bot-macos (macos-15-intel)":"bottles_macos-15-intel","test-bot-macos (macos-26)":"bottles_macos-26","test-bot-linux":"bottles_ubuntu-24.04"}; pattern=r"^https://github\.com/aRustyDev/homebrew-tap/actions/runs/([0-9]+)/job/[0-9]+$"; rows=[(re.fullmatch(pattern,checks[n]["link"]),a) for n,a in expected.items()]; sys.exit(1) if any(m is None for m,_ in rows) else None; [print(m.group(1),a) for m,a in rows]' < "$temp/checks.json" > "$temp/runs" || { echo 'Invalid tap check links' >&2; exit 1; }
    while read -r run artifact; do
      gh api "repos/aRustyDev/homebrew-tap/actions/runs/$run/artifacts" > "$temp/artifacts.json"
      python3 -c 'import json,sys; name=sys.argv[1]; artifacts=json.load(sys.stdin)["artifacts"]; sys.exit(0 if any(a["name"]==name and not a["expired"] and a["size_in_bytes"]>0 for a in artifacts) else 1)' "$artifact" < "$temp/artifacts.json" || { echo "Required bottle artifact $artifact is missing" >&2; exit 1; }
    done < "$temp/runs"
    [[ "$(gh pr view "$number" --repo aRustyDev/homebrew-tap --json headRefOid --jq .headRefOid)" == "$head" ]] || { echo 'Tap PR changed while checks ran' >&2; exit 1; }
    printf 'number=%s\nhead=%s\n' "$number" "$head" >> "$GITHUB_OUTPUT"
    exit 0
  fi
  sleep 15
done
echo 'Timed out waiting for tap test-bot checks' >&2
exit 1
