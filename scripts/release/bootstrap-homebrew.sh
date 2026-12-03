#!/usr/bin/env bash
set -euo pipefail
: "${RELEASE_VERSION:?}" "${SOURCE_SHA256:?}" "${GITHUB_OUTPUT:?}"
if [[ ! "$RELEASE_VERSION" =~ ^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]] || [[ ! "$SOURCE_SHA256" =~ ^[0-9a-f]{64}$ ]]; then
  echo 'Invalid release version or source checksum' >&2
  exit 1
fi
git fetch origin main
git switch --detach origin/main
formula=Formula/o/okf.rb
if [[ -e "$formula" ]]; then
  echo 'existing=true' >> "$GITHUB_OUTPUT"
  if grep -Fq "/okf-$RELEASE_VERSION.tar.gz" "$formula" && grep -Fq "$SOURCE_SHA256" "$formula"; then
    echo 'current=true' >> "$GITHUB_OUTPUT"
  else
    echo 'current=false' >> "$GITHUB_OUTPUT"
    # A failed publication can be retried without asking the bump action to
    # create a second PR. The wait step checks the exact formula and checksum.
    pending=$(gh pr list --state open --limit 100 --json title,author,headRepositoryOwner,files | \
      python3 -c 'import json,sys; v=sys.argv[1]; matches=[p for p in json.load(sys.stdin) if v in p["title"] and p["author"]["login"]=="app/x-repo-auth" and p["headRepositoryOwner"]["login"].lower()=="arustydev" and [f["path"] for f in p["files"]]==["Formula/o/okf.rb"]]; print("true" if len(matches)==1 else "false")' "$RELEASE_VERSION")
    echo "pending=$pending" >> "$GITHUB_OUTPUT"
  fi
  exit 0
fi
echo 'existing=false' >> "$GITHUB_OUTPUT"
echo 'current=false' >> "$GITHUB_OUTPUT"
branch="okf/v$RELEASE_VERSION"
temporary=$(mktemp)
trap 'rm -f "$temporary"' EXIT
cat > "$temporary" <<EOF
class Okf < Formula
  desc "Open Knowledge Format CLI and graph engine"
  homepage "https://github.com/aRustyDev/okf"
  url "https://github.com/aRustyDev/okf/releases/download/v$RELEASE_VERSION/okf-$RELEASE_VERSION.tar.gz"
  sha256 "$SOURCE_SHA256"
  license "MIT"

  depends_on "cmake" => :build
  depends_on "rust" => :build
  depends_on "openssl@3"

  deny_network_access!

  def fetch
    system "cargo", "fetch", *std_cargo_fetch_args
  end

  def install
    ENV["LBUG_BUILD_FROM_SOURCE"] = "1"
    ENV["OPENSSL_ROOT_DIR"] = Formula["openssl@3"].opt_prefix
    system "cargo", "install", *std_cargo_args(path: "crates/rust-okf")
  end

  test do
    system bin/"okf", "version"
    system bin/"okf", "init", testpath/"bundle"
    assert_predicate testpath/"bundle/index.md", :exist?
  end
end
EOF
if git ls-remote --exit-code --heads origin "$branch" >/dev/null; then
  git fetch origin "+refs/heads/$branch:refs/remotes/origin/$branch"
  git switch --detach "refs/remotes/origin/$branch"
  cmp -s "$temporary" "$formula" || { echo 'Existing tap branch contains a different formula' >&2; exit 1; }
else
  mkdir -p "$(dirname "$formula")"
  cp "$temporary" "$formula"
  git add "$formula"
  git -c user.name='x-repo-auth[bot]' -c user.email='2608951+x-repo-auth[bot]@users.noreply.github.com' commit -m "okf: add $RELEASE_VERSION"
  git push origin "HEAD:refs/heads/$branch"
fi
if ! gh pr view "$branch" --json state --jq '.state == "OPEN"' 2>/dev/null | grep -qx true; then
  gh pr create --base main --head "$branch" --title "okf: add $RELEASE_VERSION" --body "Add the OKF $RELEASE_VERSION release."
fi
number=$(gh pr view "$branch" --json number --jq .number)
[[ "$number" =~ ^[1-9][0-9]*$ ]] || { echo 'Invalid tap PR number' >&2; exit 1; }
printf 'number=%s\n' "$number" >> "$GITHUB_OUTPUT"
