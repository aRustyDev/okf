#!/usr/bin/env bash
set -euo pipefail
: "${RELEASE_VERSION:?}" "${SOURCE_SHA256:?}" "${INTEL_SHA256:?}" "${GITHUB_OUTPUT:?}"
if [[ ! "$RELEASE_VERSION" =~ ^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]] || [[ ! "$SOURCE_SHA256" =~ ^[0-9a-f]{64}$ ]] || [[ ! "$INTEL_SHA256" =~ ^[0-9a-f]{64}$ ]]; then
  echo 'Invalid release version or source checksum' >&2
  exit 1
fi
git fetch origin main
git switch --detach origin/main
formula=Formula/o/okf.rb
existing=false
if [[ -e "$formula" ]]; then
  existing=true
  echo 'existing=true' >> "$GITHUB_OUTPUT"
  python3 - "$formula" "$RELEASE_VERSION" <<'PY'
import pathlib, re, sys
text = pathlib.Path(sys.argv[1]).read_text()
if text.count('  # BEGIN OKF RELEASE\n') != 1 or text.count('  # END OKF RELEASE\n') != 1:
    sys.exit('Existing OKF formula does not have unique release markers')
versions = re.findall(r'/okf-([0-9]+\.[0-9]+\.[0-9]+)\.tar\.gz', text)
if len(versions) != 1:
    sys.exit('Cannot determine existing OKF formula version')
if tuple(map(int, versions[0].split('.'))) > tuple(map(int, sys.argv[2].split('.'))):
    sys.exit('Refusing to downgrade the OKF formula')
PY
  if grep -Fq "/okf-$RELEASE_VERSION.tar.gz" "$formula" && grep -Fq "$SOURCE_SHA256" "$formula" && \
     grep -Fq "/okf-$RELEASE_VERSION-macos-x86_64.tar.gz" "$formula" && grep -Fq "$INTEL_SHA256" "$formula"; then
    published=$(mktemp)
    if ! gh api "repos/aRustyDev/homebrew-tap/releases/tags/okf-$RELEASE_VERSION" > "$published" || \
       ! python3 "$(dirname "$0")/verify-homebrew-bottles.py" "$formula" "$published" "$RELEASE_VERSION"; then
      rm -f "$published"
      echo 'Existing formula is missing verified published bottles' >&2
      exit 1
    fi
    rm -f "$published"
    echo 'current=true' >> "$GITHUB_OUTPUT"
    exit 0
  fi
else
  echo 'existing=false' >> "$GITHUB_OUTPUT"
fi
echo 'current=false' >> "$GITHUB_OUTPUT"
branch="okf/v$RELEASE_VERSION"
temp=$(mktemp -d)
trap 'rm -rf "$temp"' EXIT
generated="$temp/generated.rb"
temporary="$temp/formula.rb"
cat > "$generated" <<EOF
class Okf < Formula
  desc "Open Knowledge Format CLI and graph engine"
  homepage "https://github.com/aRustyDev/okf"
  # BEGIN OKF RELEASE
  url "https://github.com/aRustyDev/okf/releases/download/v$RELEASE_VERSION/okf-$RELEASE_VERSION.tar.gz"
  sha256 "$SOURCE_SHA256"
  license all_of: ["MIT", "Apache-2.0"]

  livecheck do
    skip "OKF releases update this formula through the release workflow"
  end

  on_macos do
    on_intel do
      resource "intel-binary" do
        url "https://github.com/aRustyDev/okf/releases/download/v$RELEASE_VERSION/okf-$RELEASE_VERSION-macos-x86_64.tar.gz"
        sha256 "$INTEL_SHA256"
      end
    end
    on_arm do
      depends_on "cmake" => :build
      depends_on "rust" => :build
      depends_on "openssl@3"
    end
  end

  on_linux do
    depends_on "cmake" => :build
    depends_on "rust" => :build
    depends_on "openssl@3"
  end
  # END OKF RELEASE

  deny_network_access!

  def fetch
    return if OS.mac? && Hardware::CPU.intel?

    system "cargo", "fetch", *std_cargo_fetch_args
  end

  def install
    if OS.mac? && Hardware::CPU.intel?
      resource("intel-binary").stage do
        libexec.install "bin", "lib"
        bin.install_symlink libexec/"bin/okf"
        pkgshare.install "licenses"
      end
    else
      ENV["LBUG_BUILD_FROM_SOURCE"] = "1"
      ENV["OPENSSL_ROOT_DIR"] = formula_opt_prefix("openssl@3")
      system "cargo", "install", *std_cargo_args(path: "crates/rust-okf")
    end
  end

  test do
    system bin/"okf", "version"
    system bin/"okf", "init", testpath/"bundle"
    assert_path_exists testpath/"bundle/index.md"
  end
end
EOF
if [[ "$existing" == true ]]; then
  # Replace only the managed version, URLs, checksums and dependency blocks.
  # Preserve other tap edits and stop if the existing formula is unmanaged.
  python3 - "$formula" "$generated" "$temporary" <<'PY'
import pathlib, sys
old, new, target = map(pathlib.Path, sys.argv[1:])
old_text, new_text = old.read_text(), new.read_text()
start, end = "  # BEGIN OKF RELEASE\n", "  # END OKF RELEASE\n"
if any(text.count(start) != 1 or text.count(end) != 1 for text in (old_text, new_text)):
    sys.exit("Existing OKF formula does not have unique release markers")
old_start, old_end = old_text.index(start), old_text.index(end)
new_start, new_end = new_text.index(start), new_text.index(end)
if old_start >= old_end or new_start >= new_end:
    sys.exit("Invalid OKF release marker order")
updated = old_text[:old_start] + new_text[new_start:new_end + len(end)] + old_text[old_end + len(end):]
legacy = '        bin.install "bin/okf"\n        lib.install Dir["lib/*.dylib"]\n'
private = '        libexec.install "bin", "lib"\n        bin.install_symlink libexec/"bin/okf"\n'
if updated.count(legacy) == 1:
    updated = updated.replace(legacy, private, 1)
elif updated.count(private) != 1:
    sys.exit('Existing OKF Intel install block requires manual migration')
target.write_text(updated)
PY
else
  cp "$generated" "$temporary"
fi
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
  gh pr create --base main --head "$branch" --title "okf: update $RELEASE_VERSION" --body "Update the OKF formula for $RELEASE_VERSION."
fi
number=$(gh pr view "$branch" --json number --jq .number)
[[ "$number" =~ ^[1-9][0-9]*$ ]] || { echo 'Invalid tap PR number' >&2; exit 1; }
printf 'number=%s\n' "$number" >> "$GITHUB_OUTPUT"
