#!/usr/bin/env bash
set -euo pipefail

: "${OKF_BINARY:?}" "${OPENSSL_ROOT:?}" "${PACKAGE_DIR:?}" "${OKF_PACKAGE_ARCH:?}"
[[ "$OKF_PACKAGE_ARCH" == arm64 || "$OKF_PACKAGE_ARCH" == x86_64 ]] || { echo 'Invalid macOS architecture' >&2; exit 1; }
[[ "$(uname -m)" == "$OKF_PACKAGE_ARCH" ]] || { echo 'Packaging runner architecture mismatch' >&2; exit 1; }
lipo "$OKF_BINARY" -verify_arch "$OKF_PACKAGE_ARCH"
version=$(python3 -c 'import tomllib; print(tomllib.load(open("Cargo.toml", "rb"))["workspace"]["package"]["version"])')
[[ "$version" =~ ^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]] || { echo 'Invalid version' >&2; exit 1; }
name="okf-$version-macos-$OKF_PACKAGE_ARCH"
temp=$(mktemp -d)
trap 'rm -rf "$temp"' EXIT
mkdir -p "$temp/$name/bin" "$temp/$name/lib" "$temp/$name/licenses" "$PACKAGE_DIR"
cp "$OKF_BINARY" "$temp/$name/bin/okf"
cp "$OPENSSL_ROOT/lib/libssl.3.dylib" "$OPENSSL_ROOT/lib/libcrypto.3.dylib" "$temp/$name/lib/"
cp "$OPENSSL_ROOT/LICENSE.txt" "$temp/$name/licenses/openssl.txt"
cp LICENSE "$temp/$name/licenses/okf.txt"
chmod u+w "$temp/$name/bin/okf" "$temp/$name/lib/"*.dylib
ssl=$(otool -L "$temp/$name/bin/okf" | awk '/libssl\.3\.dylib/{print $1; exit}')
crypto=$(otool -L "$temp/$name/bin/okf" | awk '/libcrypto\.3\.dylib/{print $1; exit}')
ssl_crypto=$(otool -L "$temp/$name/lib/libssl.3.dylib" | awk '/libcrypto\.3\.dylib/{print $1; exit}')
[[ -n "$ssl" && -n "$crypto" && -n "$ssl_crypto" ]] || { echo 'Expected OpenSSL linkage not found' >&2; exit 1; }
install_name_tool -change "$ssl" @executable_path/../lib/libssl.3.dylib "$temp/$name/bin/okf"
install_name_tool -change "$crypto" @executable_path/../lib/libcrypto.3.dylib "$temp/$name/bin/okf"
install_name_tool -change "$ssl_crypto" @loader_path/libcrypto.3.dylib "$temp/$name/lib/libssl.3.dylib"
for file in "$temp/$name/bin/okf" "$temp/$name/lib/libssl.3.dylib" "$temp/$name/lib/libcrypto.3.dylib"; do
  while IFS= read -r dependency; do
    case "$dependency" in
      /usr/lib/*|/System/Library/*|@executable_path/../lib/*|@loader_path/*) ;;
      *) echo "Unexpected macOS dependency: $dependency" >&2; exit 1 ;;
    esac
  done < <(otool -L "$file" | awk 'NR > 1 {print $1}' | tail -n +"$([[ "$file" == *.dylib ]] && echo 2 || echo 1)")
done
codesign --force --sign - "$temp/$name/lib/libcrypto.3.dylib"
codesign --force --sign - "$temp/$name/lib/libssl.3.dylib"
codesign --force --sign - "$temp/$name/bin/okf"
codesign --verify --strict "$temp/$name/bin/okf"
"$temp/$name/bin/okf" version >&2
if [[ -n "${OKF_TEST_EXTENSIONS:-}" && -n "${OKF_TEST_MODEL_DIR:-}" ]]; then
  bundle="$temp/smoke"
  "$temp/$name/bin/okf" init "$bundle" >/dev/null
  printf '%s\n' '---' 'type: Table' 'title: Payment' '---' 'Customer payment account' > "$bundle/payment.md"
  "$temp/$name/bin/okf" index "$bundle" >/dev/null
  "$temp/$name/bin/okf" search "$bundle" --fts payment --extensions-dir "$OKF_TEST_EXTENSIONS" > "$temp/fts.json"
  grep -q payment.md "$temp/fts.json"
  "$temp/$name/bin/okf" search "$bundle" --semantic 'customer payment' --extensions-dir "$OKF_TEST_EXTENSIONS" --model-dir "$OKF_TEST_MODEL_DIR" > "$temp/vector.json"
  grep -q payment.md "$temp/vector.json"
fi
tar -C "$temp" -cf - "$name" | gzip -n > "$PACKAGE_DIR/$name.tar.gz"
printf '%s\n' "$PACKAGE_DIR/$name.tar.gz"
