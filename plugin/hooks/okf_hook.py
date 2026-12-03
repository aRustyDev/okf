#!/usr/bin/env python3
"""Read-only advisory hooks for the OKF Claude Code plugin."""
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys

MAX_FINDINGS = 10
MAX_CONTEXT = 4500
MAX_INPUT = 1_000_000


def run_cli(cwd, *args):
    executable = shutil.which("okf")
    if not executable:
        return None
    try:
        result = subprocess.run(
            [executable, *args], cwd=cwd, capture_output=True, text=True,
            timeout=6, check=False,
        )
        if result.returncode not in (0, 1):
            return None
        return json.loads(result.stdout)
    except (OSError, ValueError, subprocess.TimeoutExpired):
        return None


def configured_context(cwd):
    report = run_cli(cwd, "config", "show")
    if not isinstance(report, dict):
        return None
    data = report.get("data")
    settings = data.get("settings") if isinstance(data, dict) else None
    context = settings.get("context") if isinstance(settings, dict) else None
    if not isinstance(context, str) or context.startswith(("lore:", "@")):
        return None
    path = Path(context).expanduser()
    if not path.is_absolute():
        path = Path(cwd) / path
    try:
        path = path.resolve(strict=True)
        return path if path.is_dir() else None
    except OSError:
        return None


def declared_root(start):
    for directory in (start, *start.parents):
        index = directory / "index.md"
        try:
            with index.open("r", encoding="utf-8") as stream:
                first = stream.readline().rstrip("\r\n")
                if first != "---":
                    continue
                for line in stream:
                    if line.rstrip("\r\n") == "---":
                        break
                    if re.match(r"^okf_version\s*:", line):
                        return directory
        except (OSError, UnicodeError):
            continue
    return None


def bundle_for(path, cwd):
    declared = declared_root(path.parent if path.is_file() else path)
    configured = configured_context(cwd)
    if configured is not None and path.is_relative_to(configured):
        if declared is not None and declared.is_relative_to(configured):
            return declared
        return configured
    return declared


def context_for_start(event, cwd):
    root = configured_context(cwd) or declared_root(Path(cwd))
    if root is None:
        return None
    return f"OKF bundle: {root}. Use okf list and okf graph to browse; use okf validate and okf lint to check the bundle."


def context_for_edit(event, cwd):
    tool_input = event.get("tool_input")
    path_value = tool_input.get("file_path") if isinstance(tool_input, dict) else None
    if not isinstance(path_value, str) or not path_value.endswith(".md"):
        return None
    path = Path(path_value)
    if not path.is_absolute():
        path = Path(cwd) / path
    try:
        path = path.resolve(strict=True)
        if not path.is_file():
            return None
    except OSError:
        return None
    root = bundle_for(path, cwd)
    if root is None or not path.is_relative_to(root):
        return None
    relative = path.relative_to(root).as_posix()
    findings = []
    for command in ("validate", "lint"):
        report = run_cli(cwd, command, str(root), "--format", "json")
        if not isinstance(report, dict) or not isinstance(report.get("findings"), list):
            return None
        for finding in report["findings"]:
            if not isinstance(finding, dict) or finding.get("path") != relative:
                continue
            span = finding.get("span") if isinstance(finding.get("span"), dict) else {}
            location = f"{relative}:{span.get('start_line', 1)}"
            findings.append(f"{location} {finding.get('rule_id', 'okf/finding')}: {finding.get('message', '')}")
    if not findings:
        return None
    more = len(findings) - MAX_FINDINGS
    message = "OKF findings for the edited file:\n" + "\n".join(findings[:MAX_FINDINGS])
    if more > 0:
        message += f"\n{more} more findings; run okf validate and okf lint for the complete reports."
    return message[:MAX_CONTEXT]


def main():
    try:
        if not shutil.which("okf"):
            return
        raw = sys.stdin.read(MAX_INPUT + 1)
        if len(raw) > MAX_INPUT:
            return
        event = json.loads(raw)
        if not isinstance(event, dict):
            return
        cwd = event.get("cwd")
        if not isinstance(cwd, str) or not Path(cwd).is_dir():
            cwd = os.getcwd()
        name = event.get("hook_event_name")
        if name == "SessionStart":
            message = context_for_start(event, cwd)
        elif name == "PostToolUse":
            message = context_for_edit(event, cwd)
        else:
            return
        if message:
            print(json.dumps({"hookSpecificOutput": {"hookEventName": name, "additionalContext": message}}))
    except (OSError, ValueError, TypeError):
        return


if __name__ == "__main__":
    main()
