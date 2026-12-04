#!/usr/bin/env python3
"""Check that the published tap formula refers to uploaded, matching bottles."""
import json
import pathlib
import re
import sys

formula_path, release_path, version = sys.argv[1:]
formula = pathlib.Path(formula_path).read_text()
release = json.loads(pathlib.Path(release_path).read_text())
blocks = re.findall(r'(?ms)^  bottle do\n(.*?)^  end\s*$', formula)
if len(blocks) != 1:
    raise SystemExit('Expected one published bottle block')
block = blocks[0]
root = f'https://github.com/aRustyDev/homebrew-tap/releases/download/okf-{version}'
if f'root_url "{root}"' not in block:
    raise SystemExit('Unexpected bottle release URL')
assets = {a['name']: a for a in release.get('assets', [])}
for platform in ('arm64_tahoe', 'sequoia', 'x86_64_linux'):
    matches = re.findall(rf'(?m)^\s*sha256\s+[^\n]*\b{platform}:\s*"([0-9a-f]{{64}})"\s*$', block)
    name = f'okf-{version}.{platform}.bottle.tar.gz'
    asset = assets.get(name, {})
    if len(matches) != 1 or asset.get('digest') != f'sha256:{matches[0]}' or asset.get('size', 0) <= 0 or asset.get('state') != 'uploaded':
        raise SystemExit(f'Missing or mismatched published bottle: {platform}')
