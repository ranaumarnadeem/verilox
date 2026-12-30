# SPDX-License-Identifier: Apache-2.0
"""Checks how code is written: names in lower case with underscores, a name for
each generate block, and no TODO in a comment. Ends with the status 1 when it
finds something.

Usage: python style.py FILE...
"""

import re
import sys

import verilox

if len(sys.argv) < 2:
    print(__doc__, file=sys.stderr)
    sys.exit(2)

NAMED = ["ModuleDecl", "AnsiPort", "Declarator", "HierInstance"]


def findings(root):
    for node in root.walk(*NAMED):
        if node.name and not re.fullmatch(r"[a-z][a-z0-9_]*", node.name):
            yield node.child("Name").location, f"'{node.name}' is not in lower case"
    for block in root.walk("GenerateBlock"):
        if block.tokens()[0].text == "begin" and block.name is None:
            yield block.location, "generate block without a name"
    for token in root.tokens(trivia=True):
        if token.kind == "comment" and "TODO" in token.text:
            yield token.location, token.text


found = False
for root in verilox.compile(sys.argv[1:]).syntax():
    for place, message in sorted(findings(root), key=lambda f: (f[0].file, f[0].line)):
        print(f"{place}: {message}")
        found = True
sys.exit(found)
