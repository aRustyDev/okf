import pathlib
import shutil
import subprocess
import tempfile
import tomllib
import unittest

SCRIPT = pathlib.Path(__file__).with_name('bump-workspace.py')
REPO = SCRIPT.parent.parent.parent


class BumpWorkspace(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = pathlib.Path(self.temp.name)
        shutil.copy(REPO / 'Cargo.toml', self.root)
        shutil.copy(REPO / 'Cargo.lock', self.root)
        for manifest in (REPO / 'crates').glob('*/Cargo.toml'):
            dest = self.root / 'crates' / manifest.parent.name
            dest.mkdir(parents=True)
            shutil.copy(manifest, dest)

    def run_bump(self, old, new):
        return subprocess.run(['python3', str(SCRIPT), old, new], cwd=self.root, capture_output=True, text=True)

    def test_bumps_manifests_and_only_local_lock_entries(self):
        result = self.run_bump('0.1.0', '0.1.1')
        self.assertEqual(result.returncode, 0, result.stderr)
        workspace = tomllib.loads((self.root / 'Cargo.toml').read_text())
        self.assertEqual(workspace['workspace']['package']['version'], '0.1.1')
        packages = tomllib.loads((self.root / 'Cargo.lock').read_text())['package']
        for name in ('okf-format', 'okf-engine', 'okf-store', 'rust-okf'):
            self.assertEqual([p['version'] for p in packages if p['name'] == name], ['0.1.1'])
        for path in (self.root / 'crates').glob('*/Cargo.toml'):
            version = tomllib.loads(path.read_text())['package']['version']
            self.assertIn(version, ('0.1.1', {'workspace': True}))

    def test_rejects_unexpected_version(self):
        result = self.run_bump('0.2.0', '0.2.1')
        self.assertNotEqual(result.returncode, 0)


if __name__ == '__main__':
    unittest.main()
