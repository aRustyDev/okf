import json
import os
import pathlib
import subprocess
import tempfile
import unittest


SCRIPTS = pathlib.Path(__file__).resolve().parent


class HomebrewHandoff(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = pathlib.Path(self.temp.name)
        tools = self.root / "bin"
        tools.mkdir()
        gh = tools / "gh"
        gh.write_text('''#!/usr/bin/env python3
import json, os, sys
args = sys.argv[1:]
state = os.environ["TEST_SCENARIO"]
head = "b" * 40
if args[:2] == ["pr", "list"]:
    print(json.dumps([{"number": 12, "title": "okf 1.2.3", "author": {"login": "app/x-repo-auth"}, "headRepositoryOwner": {"login": "aRustyDev"}, "files": [{"path": "Formula/o/okf.rb"}]}]))
elif args[:2] == ["pr", "view"]:
    if "state,author,headRepositoryOwner,files,baseRefName" in args:
        print(json.dumps({"state":"OPEN", "author":{"login":"app/x-repo-auth"}, "baseRefName":"main", "headRepositoryOwner":{"login":"aRustyDev"}, "files":[{"path":"Formula/o/okf.rb"}]}))
    elif "state" in args:
        print("true")
    elif "number" in args:
        print("12")
    else:
        print("c" * 40 if state == "changed" else head)
elif args[:2] == ["pr", "checks"]:
    if "--json" in args:
        checks = ["test-bot-macos (macos-15-intel)", "test-bot-macos (macos-26)", "test-bot-linux"]
        print(json.dumps([{"name": n, "bucket": "fail" if state == "failed" and n == checks[-1] else "pass", "link": "https://github.com/aRustyDev/homebrew-tap/actions/runs/42/job/1"} for n in checks]))
elif args[0] == "api":
    if "repos/aRustyDev/homebrew-tap/dispatches" in args:
        payload = json.load(open(args[args.index("--input") + 1]))
        assert payload["event_type"] == "okf-bottles-ready"
        assert payload["client_payload"] == {"number":12,"head":head,"version":"1.2.3"}
        open(os.environ["TEST_ROOT"] + "/labeled", "w").close()
    elif "artifacts" in args[-1]:
        names = ["bottles_macos-15-intel", "bottles_macos-26", "bottles_ubuntu-24.04"]
        print(json.dumps({"artifacts": [{"name": n, "expired": False, "size_in_bytes": 1} for n in names if state != "missing_artifact" or n != names[0]]}))
    elif "/releases/tags/" in args[-1]:
        print(json.dumps({"assets": [{"name": f"okf-1.2.3.{p}.bottle.tar.gz", "size": 1, "state": "uploaded", "digest": "sha256:" + c * 64} for p, c in (("arm64_tahoe", "1"), ("sequoia", "2"), ("x86_64_linux", "3"))]}))
    else:
        print("https://github.com/aRustyDev/okf/releases/download/v1.2.3/okf-1.2.3.tar.gz")
        print("a" * 64)
        print("https://github.com/aRustyDev/okf/releases/download/v1.2.3/okf-1.2.3-macos-x86_64.tar.gz")
        print("d" * 64)
        print('  bottle do')
        print('    root_url "https://github.com/aRustyDev/homebrew-tap/releases/download/okf-1.2.3"')
        for p, c in (("arm64_tahoe", "1"), ("sequoia", "2"), ("x86_64_linux", "3")):
            print(f'    sha256 cellar: :any, {p}: "{c * 64}"')
        print('  end')
elif args[:2] == ["pr", "edit"]:
    open(os.environ["TEST_ROOT"] + "/labeled", "w").close()
else:
    sys.exit(1)
''')
        gh.chmod(0o755)
        self.env = {**os.environ, "PATH": f"{tools}:{os.environ['PATH']}",
                    "TEST_ROOT": str(self.root), "TEST_SCENARIO": "ok",
                    "RELEASE_VERSION": "1.2.3", "SOURCE_SHA256": "a" * 64, "INTEL_SHA256": "d" * 64,
                    "GITHUB_OUTPUT": str(self.root / "output"), "TAP_PR_NUMBER": "12"}

    def run_script(self, name):
        return subprocess.run(["bash", str(SCRIPTS / name)], cwd=self.root,
                              env=self.env, text=True, capture_output=True)

    def test_checked_pr_is_published(self):
        result = self.run_script("wait-homebrew.sh")
        self.assertEqual(result.returncode, 0, result.stderr)
        output = (self.root / "output").read_text()
        self.assertIn("number=12", output)
        self.assertIn(f"head={'b' * 40}", output)
        self.env.update(TAP_PR_NUMBER="12", TAP_PR_HEAD="b" * 40)
        result = self.run_script("publish-homebrew.sh")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue((self.root / "labeled").exists())

    def test_failed_tap_check_is_not_accepted(self):
        self.env["TEST_SCENARIO"] = "failed"
        result = self.run_script("wait-homebrew.sh")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("did not all pass", result.stderr)

    def test_green_job_without_bottle_is_not_accepted(self):
        self.env["TEST_SCENARIO"] = "missing_artifact"
        result = self.run_script("wait-homebrew.sh")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Required bottle artifact", result.stderr)

    def test_changed_pr_is_not_labeled(self):
        self.env.update(TEST_SCENARIO="changed", TAP_PR_NUMBER="12", TAP_PR_HEAD="b" * 40)
        result = self.run_script("publish-homebrew.sh")
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse((self.root / "labeled").exists())

    def test_bootstrap_creates_formula_and_retries_without_changes(self):
        remote = self.root / "tap.git"
        tap = self.root / "tap"
        subprocess.run(["git", "init", "--quiet", "--bare", str(remote)], check=True)
        subprocess.run(["git", "init", "--quiet", "-b", "main", str(tap)], check=True)
        (tap / "README.md").write_text("Tap\n")
        subprocess.run(["git", "add", "README.md"], cwd=tap, check=True)
        subprocess.run(["git", "-c", "user.name=Test", "-c", "user.email=test@example.com",
                        "-c", "commit.gpgsign=false", "commit", "--quiet", "-m", "init"], cwd=tap, check=True)
        subprocess.run(["git", "remote", "add", "origin", str(remote)], cwd=tap, check=True)
        subprocess.run(["git", "push", "--quiet", "origin", "main"], cwd=tap, check=True)
        self.env["GIT_CONFIG_GLOBAL"] = os.devnull
        for _ in range(2):
            result = subprocess.run(["bash", str(SCRIPTS / "bootstrap-homebrew.sh")],
                                    cwd=tap, env=self.env, text=True, capture_output=True)
            self.assertEqual(result.returncode, 0, result.stderr)
        formula = (tap / "Formula/o/okf.rb").read_text()
        self.assertIn('formula_opt_prefix("openssl@3")', formula)
        self.assertIn('assert_path_exists testpath/"bundle/index.md"', formula)
        self.assertIn("a" * 64, formula)
        self.assertIn("d" * 64, formula)
        self.assertIn("okf-1.2.3-macos-x86_64.tar.gz", formula)
        self.assertIn('resource "intel-binary" do', formula)
        self.assertIn('resource("intel-binary").stage do', formula)
        self.assertNotIn('version "1.2.3"', formula)
        formula = formula.replace(
            '        libexec.install "bin", "lib"\n        bin.install_symlink libexec/"bin/okf"\n',
            '        bin.install "bin/okf"\n        lib.install Dir["lib/*.dylib"]\n',
        )
        # A later release changes only the marked release block and preserves
        # tap-owned edits elsewhere in the formula.
        subprocess.run(["git", "switch", "--quiet", "main"], cwd=tap, check=True)
        (tap / "Formula/o").mkdir(parents=True, exist_ok=True)
        (tap / "Formula/o/okf.rb").write_text(formula + "# tap-owned note\n")
        subprocess.run(["git", "add", "Formula/o/okf.rb"], cwd=tap, check=True)
        subprocess.run(["git", "-c", "user.name=Test", "-c", "user.email=test@example.com",
                        "-c", "commit.gpgsign=false", "commit", "--quiet", "-m", "publish"], cwd=tap, check=True)
        subprocess.run(["git", "push", "--quiet", "origin", "main"], cwd=tap, check=True)
        result = subprocess.run(["bash", str(SCRIPTS / "bootstrap-homebrew.sh")],
                                cwd=tap, env=self.env, text=True, capture_output=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("missing verified published bottles", result.stderr)
        subprocess.run(["git", "switch", "--quiet", "main"], cwd=tap, check=True)
        bottle = '  bottle do\n    root_url "https://github.com/aRustyDev/homebrew-tap/releases/download/okf-1.2.3"\n'
        bottle += ''.join(f'    sha256 cellar: :any, {p}: "{c * 64}"\n' for p, c in
                          (("arm64_tahoe", "1"), ("sequoia", "2"), ("x86_64_linux", "3"))) + '  end\n\n'
        (tap / "Formula/o/okf.rb").write_text((formula + "# tap-owned note\n").replace('  test do\n', bottle + '  test do\n'))
        subprocess.run(["git", "add", "Formula/o/okf.rb"], cwd=tap, check=True)
        subprocess.run(["git", "-c", "user.name=Test", "-c", "user.email=test@example.com",
                        "-c", "commit.gpgsign=false", "commit", "--quiet", "-m", "bottles"], cwd=tap, check=True)
        subprocess.run(["git", "push", "--quiet", "origin", "main"], cwd=tap, check=True)
        result = subprocess.run(["bash", str(SCRIPTS / "bootstrap-homebrew.sh")],
                                cwd=tap, env=self.env, text=True, capture_output=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("current=true", (self.root / "output").read_text())
        self.env.update(RELEASE_VERSION="1.2.4", SOURCE_SHA256="b" * 64, INTEL_SHA256="c" * 64)
        result = subprocess.run(["bash", str(SCRIPTS / "bootstrap-homebrew.sh")],
                                cwd=tap, env=self.env, text=True, capture_output=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        updated = (tap / "Formula/o/okf.rb").read_text()
        self.assertIn("# tap-owned note", updated)
        self.assertIn("okf-1.2.4-macos-x86_64.tar.gz", updated)
        self.assertIn("b" * 64, updated)
        self.assertIn("c" * 64, updated)
        self.assertIn('libexec.install "bin", "lib"', updated)
        self.assertNotIn('lib.install Dir["lib/*.dylib"]', updated)
        subprocess.run(["git", "switch", "--quiet", "main"], cwd=tap, check=True)
        (tap / "Formula/o/okf.rb").write_text("class Okf < Formula\nend\n")
        subprocess.run(["git", "add", "Formula/o/okf.rb"], cwd=tap, check=True)
        subprocess.run(["git", "-c", "user.name=Test", "-c", "user.email=test@example.com",
                        "-c", "commit.gpgsign=false", "commit", "--quiet", "-m", "unmanaged"], cwd=tap, check=True)
        subprocess.run(["git", "push", "--quiet", "origin", "main"], cwd=tap, check=True)
        self.env.update(RELEASE_VERSION="1.2.5")
        result = subprocess.run(["bash", str(SCRIPTS / "bootstrap-homebrew.sh")],
                                cwd=tap, env=self.env, text=True, capture_output=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("does not have unique release markers", result.stderr)


if __name__ == "__main__":
    unittest.main()
