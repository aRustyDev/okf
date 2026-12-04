import os
import pathlib
import subprocess
import tempfile
import unittest


PROMOTE = pathlib.Path(__file__).with_name("promote.sh")


class PromoteRelease(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = pathlib.Path(self.temp.name)
        self.repo = self.root / "repo"
        self.remote = self.root / "remote.git"
        self.run_git(self.root, "init", "--quiet", "--bare", "--object-format=sha1", str(self.remote))
        self.run_git(self.root, "init", "--quiet", "--object-format=sha1", str(self.repo))
        (self.repo / "content").write_text("release contents\n")
        self.git("add", "content")
        self.git("-c", "user.name=Test", "-c", "user.email=test@example.com", "-c", "commit.gpgsign=false", "commit", "--quiet", "-m", "release")
        self.head = self.git("rev-parse", "HEAD").stdout.strip()
        self.git("remote", "add", "origin", str(self.remote))
        self.git("push", "--quiet", "origin", "HEAD:refs/heads/main")
        tools = self.root / "bin"
        tools.mkdir()
        gh = tools / "gh"
        gh.write_text('''#!/bin/bash
set -eu
case "$1 $2" in
  'release view') [[ "$3" == "v1.2.3-rc.1" || -f "$TEST_STATE/promoted" ]] ;;
  'release upload') cp "$4" "$TEST_STATE/$(basename "$4")" ;;
  'release download') [[ -f "$TEST_STATE/$5" ]] || exit 1; mkdir -p "$7"; cp "$TEST_STATE/$5" "$7/$5" ;;
  'api --method') touch "$TEST_STATE/promoted" ;;
  'api repos/example/okf/releases/tags/v1.2.3-rc.1') echo 42 ;;
  *) exit 1 ;;
esac
''')
        gh.chmod(0o755)
        (self.root / "package").mkdir()
        intel = self.root / "package" / "okf-1.2.3-macos-x86_64.tar.gz"
        intel.write_bytes(b"tested Intel package")
        self.env = {**os.environ, "PATH": f"{tools}:{os.environ['PATH']}", "TEST_STATE": str(self.root), "RELEASE_VERSION": "1.2.3", "RELEASE_CANDIDATE": "v1.2.3-rc.1", "RELEASE_COMMIT": self.head, "GITHUB_REPOSITORY": "example/okf", "INTEL_PACKAGE": str(intel)}

    def run_git(self, directory, *args):
        return subprocess.run(["git", *args], cwd=directory, check=True, text=True, capture_output=True)

    def git(self, *args):
        return self.run_git(self.repo, *args)

    def promote(self):
        return subprocess.run(["bash", str(PROMOTE)], cwd=self.repo, env=self.env, text=True, capture_output=True)

    def test_promotion_and_retry_preserve_source_archive(self):
        first = self.promote()
        self.assertEqual(first.returncode, 0, first.stderr)
        self.assertEqual(self.git("rev-parse", "v1.2.3^{}").stdout.strip(), self.head)
        second = self.promote()
        self.assertEqual(second.returncode, 0, second.stderr)
        self.assertEqual(first.stdout, second.stdout)

    def test_rejects_existing_asset_conflict(self):
        first = self.promote()
        self.assertEqual(first.returncode, 0, first.stderr)
        (self.root / "okf-1.2.3.tar.gz").write_bytes(b"different")
        result = self.promote()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("conflicts", result.stderr)

    def test_rejects_conflicting_intel_package(self):
        first = self.promote()
        self.assertEqual(first.returncode, 0, first.stderr)
        (self.root / "okf-1.2.3-macos-x86_64.tar.gz").write_bytes(b"different")
        result = self.promote()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("conflicts", result.stderr)

    def test_requires_intel_package_before_tagging(self):
        pathlib.Path(self.env["INTEL_PACKAGE"]).unlink()
        result = self.promote()
        self.assertNotEqual(result.returncode, 0)
        self.assertNotEqual(self.git("tag", "--list", "v1.2.3").stdout.strip(), "v1.2.3")


if __name__ == "__main__":
    unittest.main()
