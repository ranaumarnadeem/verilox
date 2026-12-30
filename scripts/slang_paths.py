# SPDX-License-Identifier: Apache-2.0
"""Path and text helpers for the optional pyslang fixture checks."""

from pathlib import Path, PurePath


def slang_path(path: PurePath) -> str:
    """Use forward slashes, which pyslang accepts on Windows and POSIX."""
    return path.as_posix()


def command_line(arguments: list[str]) -> str:
    """Quote paths with spaces without rewriting slang's parameter escapes."""
    def quote(argument: str) -> str:
        if not any(character.isspace() for character in argument):
            return argument
        return f'"{argument.replace(chr(34), chr(92) + chr(34))}"'

    return " ".join(quote(argument) for argument in arguments)


def read_utf8(path: Path) -> str:
    """Read fixture and reference files independent of the host locale."""
    return path.read_text(encoding="utf-8")


def write_utf8(path: Path, text: str) -> None:
    """Write generated references in the repository's UTF-8 encoding."""
    path.write_text(text, encoding="utf-8", newline="\n")
