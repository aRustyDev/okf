import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

HOOK = Path(__file__).resolve().parents[1] / "hooks" / "okf_hook.py"


class HookTest(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.base = Path(self.temp.name)
        self.bundle = self.base / "bundle"
        self.bundle.mkdir()
        (self.bundle / "index.md").write_text("---\nokf_version: '0.3'\n---\n\n# Index\n")
        (self.bundle / "concept.md").write_text("---\ntype: Table\n---\n")
        self.bin = self.base / "bin"
        self.bin.mkdir()
        executable = self.bin / "okf"
        executable.write_text('''#!/usr/bin/env python3
import json, os, sys
if sys.argv[1:3] == ['config', 'show']:
    print(json.dumps({'data': {'settings': {'context': os.environ['OKF_TEST_BUNDLE']}}}))
elif sys.argv[1] == 'validate':
    print(json.dumps({'findings': [{'path': 'concept.md', 'rule_id': 'okf/example', 'message': 'Needs review', 'span': {'start_line': 2}}]}))
elif sys.argv[1] == 'lint':
    print(json.dumps({'findings': []}))
''')
        executable.chmod(0o755)
        self.env = dict(os.environ, PATH=str(self.bin) + os.pathsep + os.environ.get("PATH", ""), OKF_TEST_BUNDLE=str(self.bundle), PYTHONDONTWRITEBYTECODE="1")

    def run_hook(self, event):
        result = subprocess.run([sys.executable, str(HOOK)], input=json.dumps(event), text=True, capture_output=True, env=self.env, check=False)
        self.assertEqual(result.returncode, 0, result.stderr)
        return json.loads(result.stdout) if result.stdout else None

    def test_session_and_edit_are_advisory_without_writes(self):
        before = {p.relative_to(self.bundle): p.read_bytes() for p in self.bundle.rglob('*') if p.is_file()}
        start = self.run_hook({"hook_event_name": "SessionStart", "cwd": str(self.bundle)})
        self.assertEqual(start["hookSpecificOutput"]["hookEventName"], "SessionStart")
        self.assertIn(str(self.bundle), start["hookSpecificOutput"]["additionalContext"])
        result = self.run_hook({"hook_event_name": "PostToolUse", "cwd": str(self.bundle), "tool_input": {"file_path": "concept.md"}})
        message = result["hookSpecificOutput"]["additionalContext"]
        self.assertIn("concept.md:2 okf/example: Needs review", message)
        after = {p.relative_to(self.bundle): p.read_bytes() for p in self.bundle.rglob('*') if p.is_file()}
        self.assertEqual(before, after)

    def test_unrelated_edit_and_missing_cli_are_silent(self):
        self.assertIsNone(self.run_hook({"hook_event_name": "PostToolUse", "cwd": str(self.bundle), "tool_input": {"file_path": "unknown.py"}}))
        (self.bin / "okf").unlink()
        self.env["PATH"] = str(self.bin)
        self.assertIsNone(self.run_hook({"hook_event_name": "PostToolUse", "cwd": str(self.bundle), "tool_input": {"file_path": "concept.md"}}))
        self.assertIsNone(self.run_hook({"hook_event_name": "SessionStart", "cwd": str(self.bundle)}))

    def test_invalid_event_fails_open(self):
        result = subprocess.run([sys.executable, str(HOOK)], input="{bad", text=True, capture_output=True, env=self.env, check=False)
        self.assertEqual(result.returncode, 0)
        self.assertEqual(result.stdout, "")


if __name__ == "__main__":
    unittest.main()
