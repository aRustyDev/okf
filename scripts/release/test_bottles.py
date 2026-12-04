import json
import pathlib
import subprocess
import tempfile
import unittest

SCRIPT = pathlib.Path(__file__).with_name('verify-homebrew-bottles.py')


class PublishedBottles(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = pathlib.Path(self.tmp.name)
        self.platforms = {'arm64_tahoe': '1', 'sequoia': '2', 'x86_64_linux': '3'}
        self.formula = self.root / 'formula.rb'
        self.formula.write_text('  bottle do\n    root_url "https://github.com/aRustyDev/homebrew-tap/releases/download/okf-1.2.3"\n' + ''.join(f'    sha256 cellar: :any, {p}: "{c * 64}"\n' for p, c in self.platforms.items()) + '  end\n')
        self.assets = [{'name': f'okf-1.2.3.{p}.bottle.tar.gz', 'size': 10, 'state': 'uploaded', 'digest': 'sha256:' + c * 64} for p, c in self.platforms.items()]

    def verify(self):
        release = self.root / 'release.json'
        release.write_text(json.dumps({'assets': self.assets}))
        return subprocess.run(['python3', str(SCRIPT), str(self.formula), str(release), '1.2.3'], capture_output=True, text=True)

    def test_requires_all_published_matching_bottles(self):
        self.assertEqual(self.verify().returncode, 0)
        self.assets.pop()
        self.assertNotEqual(self.verify().returncode, 0)
        self.assets.append({'name': 'okf-1.2.3.x86_64_linux.bottle.tar.gz', 'size': 10, 'state': 'uploaded', 'digest': 'sha256:' + 'f' * 64})
        self.assertNotEqual(self.verify().returncode, 0)

    def test_rejects_wrong_release_url(self):
        self.formula.write_text(self.formula.read_text().replace('okf-1.2.3', 'okf-1.2.2'))
        self.assertNotEqual(self.verify().returncode, 0)


if __name__ == '__main__':
    unittest.main()
