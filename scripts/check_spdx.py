# SPDX-License-Identifier: Apache-2.0
"""Checks that every tracked Rust, Python and shell source starts with the
SPDX license line (after a shebang). With --fix, adds the missing lines.

Usage: python3 scripts/check_spdx.py [--fix]
"""

import subprocess
import sys
from pathlib import Path

TAG = "SPDX-License-Identifier: Apache-2.0"
COMMENT = {".rs": "//", ".py": "#", ".pyi": "#", ".sh": "#"}


def tracked(root: Path) -> list:
    out = subprocess.run(
        ["git", "ls-files", "*.rs", "*.py", "*.pyi", "*.sh"],
        cwd=root,
        check=True,
        capture_output=True,
        text=True,
    ).stdout
    return [root / p for p in out.splitlines()]


def main() -> int:
    fix = "--fix" in sys.argv[1:]
    root = Path(__file__).resolve().parent.parent
    missing = []
    for path in tracked(root):
        text = path.read_text(encoding="utf-8")
        lines = text.splitlines(keepends=True)
        at = 1 if path.suffix != ".rs" and lines and lines[0].startswith("#!/") else 0
        if at < len(lines) and TAG in lines[at]:
            continue
        missing.append(path.relative_to(root))
        if fix:
            lines.insert(at, f"{COMMENT[path.suffix]} {TAG}\n")
            path.write_text("".join(lines), encoding="utf-8")
    if missing and not fix:
        for p in missing:
            print(f"missing SPDX line: {p}")
        return 1
    print(f"{'added' if fix else 'checked'} SPDX lines: {len(missing) if fix else 'all present'}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
