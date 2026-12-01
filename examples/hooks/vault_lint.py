#!/usr/bin/env python3
"""Example Stop hook: ask the agent to fix lint findings in the notes it changed.

The hook reads the Stop event on stdin and runs `pkm lint --diff --format json`
in the vault, which checks only staged, unstaged and untracked notes. If there
are findings, the first Stop is blocked and the findings go back to the agent.
When the agent stops again, the hook lets the turn end.
"""

import json
from pathlib import Path
import subprocess
import sys

VAULT = Path(__file__).resolve().parents[1]
MAX_LINES = 50


def lint_changed_notes():
    run = subprocess.run(
        ["pkm", "lint", "--diff", "--format", "json"],
        cwd=VAULT,
        capture_output=True,
        text=True,
    )
    try:
        return json.loads(run.stdout).get("issues", []), None
    except json.JSONDecodeError:
        return [], (run.stderr or run.stdout).strip()[:500]


def main():
    try:
        event = json.load(sys.stdin)
    except json.JSONDecodeError:
        event = {}
    if event.get("stop_hook_active"):
        return

    issues, error = lint_changed_notes()
    if error:
        print(json.dumps({"systemMessage": f"pkm lint did not run: {error}"}))
        return
    if not issues:
        return

    lines = [
        f"- {issue.get('file', '?')}: {issue.get('detail') or issue.get('type', 'issue')}"
        for issue in issues[:MAX_LINES]
    ]
    if len(issues) > MAX_LINES:
        lines.append(f"- … and {len(issues) - MAX_LINES} more")
    reason = "pkm lint found issues in the notes you changed:\n" + "\n".join(lines)
    print(json.dumps({"decision": "block", "reason": reason}))


if __name__ == "__main__":
    main()
