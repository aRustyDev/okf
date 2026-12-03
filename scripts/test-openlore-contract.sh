#!/bin/sh
# Run the authenticated snapshot contract test against a local OpenLore checkout.
set -eu
if [ "$#" -ne 2 ]; then
  echo "usage: $0 OPENLORE_CHECKOUT OKF_BINARY" >&2
  exit 2
fi
source_dir=$(cd "$1" && pwd)
binary_dir=$(cd "$(dirname "$2")" && pwd)
binary="$binary_dir/$(basename "$2")"
script_dir=$(CDPATH='' cd -- "$(dirname "$0")" && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/okf-openlore-contract.XXXXXXXX")
trap 'rm -rf "$work"' EXIT HUP INT TERM
mkdir "$work/source"
tar -C "$source_dir" --exclude=.git -cf - . | tar -C "$work/source" -xf -
cp "$script_dir/openlore/okf_contract_test.go" "$work/source/pkg/openlore/okf_contract_external_test.go"
cd "$work/source"
OKF_TEST_BINARY="$binary" go test ./pkg/openlore -run '^TestOKFDocstoreContract$' -count=1
