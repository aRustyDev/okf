#!/usr/bin/env python3
"""Bump workspace manifests and local lockfile entries for a non-code release."""
import pathlib
import re
import sys
import tomllib

root = pathlib.Path.cwd()
old, new = sys.argv[1:]
workspace = tomllib.loads((root / 'Cargo.toml').read_text())
if workspace['workspace']['package']['version'] != old:
    raise SystemExit('Unexpected workspace version')


def replace_version(path, section, expected):
    text = path.read_text()
    pattern = rf'(?ms)(^\[{re.escape(section)}\]\s*\n(?:(?!^\[).)*?^version\s*=\s*"){re.escape(expected)}("\s*$)'
    updated, count = re.subn(pattern, rf'\g<1>{new}\g<2>', text, count=1)
    if count != 1:
        raise SystemExit(f'Cannot update version in {path}')
    path.write_text(updated)


members = workspace['workspace']['members']
names = []
for member in members:
    path = root / member / 'Cargo.toml'
    package = tomllib.loads(path.read_text())['package']
    names.append(package['name'])
    version = package['version']
    if isinstance(version, str):
        if version != old:
            raise SystemExit(f'Unexpected version in {path}')
        replace_version(path, 'package', old)
    elif version != {'workspace': True}:
        raise SystemExit(f'Unexpected version in {path}')
replace_version(root / 'Cargo.toml', 'workspace.package', old)
lock = root / 'Cargo.lock'
text = lock.read_text()
for name in names:
    pattern = rf'(?m)(^\[\[package\]\]\nname = "{re.escape(name)}"\nversion = "){re.escape(old)}("$)'
    text, count = re.subn(pattern, rf'\g<1>{new}\g<2>', text)
    if count != 1:
        raise SystemExit(f'Cannot update lockfile entry for {name}')
lock.write_text(text)
