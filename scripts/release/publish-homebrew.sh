#!/usr/bin/env bash
set -euo pipefail
: "${TAP_PR_NUMBER:?}" "${TAP_PR_HEAD:?}" "${RELEASE_VERSION:?}" "${SOURCE_SHA256:?}" "${INTEL_SHA256:?}"
[[ "$TAP_PR_NUMBER" =~ ^[1-9][0-9]*$ && "$TAP_PR_HEAD" =~ ^[0-9a-f]{40}$ && "$SOURCE_SHA256" =~ ^[0-9a-f]{64}$ && "$INTEL_SHA256" =~ ^[0-9a-f]{64}$ ]] || { echo 'Invalid tap PR details' >&2; exit 1; }
[[ "$RELEASE_VERSION" =~ ^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]] || { echo 'Invalid version' >&2; exit 1; }
[[ "$(gh pr view "$TAP_PR_NUMBER" --repo aRustyDev/homebrew-tap --json headRefOid --jq .headRefOid)" == "$TAP_PR_HEAD" ]] || { echo 'Tap PR changed after verification' >&2; exit 1; }
temp=$(mktemp -d)
trap 'rm -rf "$temp"' EXIT
python3 -c 'import json,os; print(json.dumps({"event_type":"okf-bottles-ready","client_payload":{"number":int(os.environ["TAP_PR_NUMBER"]),"head":os.environ["TAP_PR_HEAD"],"version":os.environ["RELEASE_VERSION"]}}))' > "$temp/dispatch.json"
gh api --method POST repos/aRustyDev/homebrew-tap/dispatches --input "$temp/dispatch.json"
deadline=$((SECONDS + 3300))
while (( SECONDS < deadline )); do
  if gh api -H 'Accept: application/vnd.github.raw+json' repos/aRustyDev/homebrew-tap/contents/Formula/o/okf.rb > "$temp/formula" 2>/dev/null && \
     grep -Fq "/okf-$RELEASE_VERSION.tar.gz" "$temp/formula" && grep -Fq "$SOURCE_SHA256" "$temp/formula" && \
     grep -Fq "/okf-$RELEASE_VERSION-macos-x86_64.tar.gz" "$temp/formula" && grep -Fq "$INTEL_SHA256" "$temp/formula" && \
     gh api "repos/aRustyDev/homebrew-tap/releases/tags/okf-$RELEASE_VERSION" > "$temp/release.json" 2>/dev/null && \
     python3 "$(dirname "$0")/verify-homebrew-bottles.py" "$temp/formula" "$temp/release.json" "$RELEASE_VERSION" 2>/dev/null; then
    echo "Homebrew tap published OKF $RELEASE_VERSION"
    exit 0
  fi
  sleep 30
done
echo 'Timed out waiting for the tap publication workflow' >&2
exit 1
