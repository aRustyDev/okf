import os
import pathlib
import subprocess
import tempfile
import unittest


VERIFY = pathlib.Path(__file__).with_name("verify.sh")


class VerifyRelease(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.root = pathlib.Path(self.temp.name)
        self.addCleanup(self.temp.cleanup)
        self.git("init", "--quiet", "--object-format=sha1")
        (self.root / "Cargo.toml").write_text('[workspace.package]\nversion = "0.1.0"\n')
        self.git("add", "Cargo.toml")
        self.git("-c", "user.name=Test", "-c", "user.email=test@example.com", "-c", "commit.gpgsign=false", "commit", "--quiet", "-m", "candidate")
        self.head = self.git("rev-parse", "HEAD").stdout.strip()
        self.git("-c", "tag.gpgSign=false", "tag", "v0.1.0-rc.1")
        tool_dir = self.root / "bin"
        tool_dir.mkdir()
        gh = tool_dir / "gh"
        gh.write_text('#!/bin/sh\nprintf "true\\n"\n')
        gh.chmod(0o755)
        self.env = {
            **os.environ,
            "PATH": f"{tool_dir}:{os.environ['PATH']}",
            "PR_HEAD_REF": "rc/v0.1.0",
            "PR_HEAD_SHA": self.head,
            "PR_HEAD_REPOSITORY": "example/okf",
            "PR_AUTHOR": "x-repo-auth[bot]",
            "MERGE_SHA": self.head,
            "GITHUB_REPOSITORY": "example/okf",
            "GITHUB_OUTPUT": str(self.root / "output"),
        }

    def git(self, *args):
        return subprocess.run(["git", *args], cwd=self.root, check=True, text=True, capture_output=True)

    def verify(self):
        return subprocess.run(["bash", str(VERIFY)], cwd=self.root, env=self.env, text=True, capture_output=True)

    def test_accepts_matching_candidate(self):
        result = self.verify()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("candidate=v0.1.0-rc.1", (self.root / "output").read_text())

    def test_rejects_fork_and_wrong_author(self):
        self.env["PR_HEAD_REPOSITORY"] = "attacker/okf"
        self.assertNotEqual(self.verify().returncode, 0)
        self.env["PR_HEAD_REPOSITORY"] = "example/okf"
        self.env["PR_AUTHOR"] = "attacker"
        self.assertNotEqual(self.verify().returncode, 0)

    def test_rejects_changed_merge_tree_and_wrong_version(self):
        (self.root / "changed").write_text("changed")
        self.git("add", "changed")
        self.git("-c", "user.name=Test", "-c", "user.email=test@example.com", "-c", "commit.gpgsign=false", "commit", "--quiet", "-m", "change")
        self.env["MERGE_SHA"] = self.git("rev-parse", "HEAD").stdout.strip()
        self.assertNotEqual(self.verify().returncode, 0)
        self.env["MERGE_SHA"] = self.head
        self.env["PR_HEAD_REF"] = "rc/v0.2.0"
        self.assertNotEqual(self.verify().returncode, 0)

    def test_accepts_retry_only_when_stable_tag_matches(self):
        gh = self.root / "bin" / "gh"
        gh.write_text('''#!/bin/sh
case "$2" in
  */v0.1.0-rc.1) exit 1 ;;
  */v0.1.0) printf 'false\\n' ;;
  *) exit 1 ;;
esac
''')
        self.assertNotEqual(self.verify().returncode, 0)
        self.git("-c", "tag.gpgSign=false", "tag", "v0.1.0")
        result = self.verify()
        self.assertEqual(result.returncode, 0, result.stderr)


if __name__ == "__main__":
    unittest.main()
