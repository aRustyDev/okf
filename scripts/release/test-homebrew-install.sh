#!/usr/bin/env bash
set -euo pipefail
: "${RELEASE_VERSION:?}"

brew tap arustydev/tap
tap=$(brew --repository arustydev/tap)
previous=''
while IFS= read -r commit; do
  version=$(git -C "$tap" show "$commit:Formula/o/okf.rb" 2>/dev/null | \
    sed -nE 's|.*\/okf-([0-9]+\.[0-9]+\.[0-9]+)\.tar\.gz.*|\1|p' | head -1)
  if [[ -n "$version" && "$version" != "$RELEASE_VERSION" ]]; then
    previous=$commit
    break
  fi
done < <(git -C "$tap" log --format=%H -- Formula/o/okf.rb)

if [[ -n "$previous" ]]; then
  git -C "$tap" switch --detach "$previous"
  HOMEBREW_NO_AUTO_UPDATE=1 brew install arustydev/tap/okf
  okf version
  git -C "$tap" switch main
  brew update
  brew upgrade okf
  [[ "$(okf version)" == "okf $RELEASE_VERSION (OKF 0.3)" ]]
  brew uninstall okf
else
  echo 'No previous tap release exists; upgrade test starts with the next release.'
fi

brew install arustydev/tap/okf
[[ "$(okf version)" == "okf $RELEASE_VERSION (OKF 0.3)" ]]
brew info --json=v2 arustydev/tap/okf | python3 -c 'import json,sys; f=json.load(sys.stdin)["formulae"][0]; i=f["installed"][0]; assert i["poured_from_bottle"] and i["version"]==sys.argv[1] and f["tap"].lower()=="arustydev/tap"' "$RELEASE_VERSION"
