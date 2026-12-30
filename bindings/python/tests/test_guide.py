# SPDX-License-Identifier: Apache-2.0
"""Runs the examples of the guide and of the READMEs and compares what they
print with the output that the page shows.

Each page has its own folder, with the designs of `examples` and the scripts
of `bindings/python/examples` in it. On a page, in order:

- a block that starts with the line `// NAME` is the file of that name;
- a `systemverilog` block without a name replaces the lines of the file before
  it that go from the first to the last line of the block;
- `python` blocks run in one namespace, and an `sh` block runs its Python
  scripts;
- a `text` block right after a block that ran is its output, in which `...`
  stands for any text. A block that prints something needs one.
"""

import contextlib
import doctest
import io
import os
import re
import shlex
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
DESIGNS = ROOT / "examples"
SCRIPTS = ROOT / "bindings" / "python" / "examples"
GUIDE = ROOT / "docs" / "src"
# Its examples are parts of a larger design.
NOT_RUN = {GUIDE / "dataflow.md"}
PAGES = [
    p
    for p in [ROOT / "README.md", ROOT / "bindings/python/README.md", *sorted(GUIDE.rglob("*.md"))]
    if p not in NOT_RUN and re.search(r"^```(python|sh\npython )", p.read_text(encoding="utf-8"), re.M)
]


def run_python(code, page, scope):
    out = io.StringIO()
    with contextlib.redirect_stdout(out):
        exec(compile(code, page, "exec"), scope)
    return out.getvalue()


def run_script(*arguments):
    return subprocess.run(
        [sys.executable, *arguments], capture_output=True, text=True, timeout=60
    )


def run_scripts(lines):
    out = ""
    for line in lines.splitlines():
        program, *arguments = shlex.split(line)
        if program == "python" and arguments[0].endswith(".py"):
            result = run_script(*arguments)
            if result.stderr:
                raise AssertionError(f"{line}\n{result.stderr}")
            out += result.stdout
    return out


def compare(shown, printed):
    check = doctest.OutputChecker()
    if not check.check_output(shown, printed, doctest.ELLIPSIS):
        example = doctest.Example("", shown)
        raise AssertionError(check.output_difference(example, printed, doctest.REPORT_NDIFF))


def replace_lines(path, block):
    text, new = path.read_text().splitlines(), block.splitlines()
    first = text.index(new[0])
    last = text.index(new[-1], first)
    text[first : last + 1] = new
    path.write_text("\n".join(text) + "\n", newline="\n")


def run_page(page):
    """Runs the blocks of a page in the current folder."""
    text = page.read_text(encoding="utf-8")
    scope = {"__name__": "__main__"}
    file, printed, end = None, "", 0
    for block in re.finditer(r"^```(\S*)\n(.*?)^```$", text, re.S | re.M):
        language, code = block.groups()
        directly = not text[end : block.start()].strip()
        end = block.end()
        if printed:
            compare(code if language == "text" and directly else "", printed)
            printed = ""
            continue
        name = re.match(r"// (\S+\.\w+)\n", code)
        if name:
            file = Path(name[1])
            if not file.exists():
                file.write_text(code, newline="\n")
            elif file.read_text() != code:
                raise AssertionError(f"{file} is not the one in examples")
        elif language == "systemverilog":
            replace_lines(file, code)
        elif language == "python":
            printed = run_python(code, str(page), scope)
        elif language == "sh":
            printed = run_scripts(code)
    compare("", printed)


@contextlib.contextmanager
def example_folder():
    """A folder with the designs and scripts, as the current one."""
    home = os.getcwd()
    with tempfile.TemporaryDirectory() as folder:
        shutil.copytree(DESIGNS, folder, dirs_exist_ok=True)
        shutil.copytree(SCRIPTS, folder, dirs_exist_ok=True)
        os.chdir(folder)
        try:
            yield
        finally:
            os.chdir(home)


class Guide(unittest.TestCase):
    def test_pages(self):
        for page in PAGES:
            with self.subTest(page.relative_to(ROOT)), example_folder():
                run_page(page)

    def test_every_script_is_on_a_page(self):
        text = "".join(p.read_text(encoding="utf-8") for p in PAGES)
        for script in SCRIPTS.glob("*.py"):
            self.assertIn(f"\npython {script.name} ", text)

    def test_examples_print_usage_without_arguments(self):
        with example_folder():
            for script in sorted(SCRIPTS.glob("*.py")):
                with self.subTest(script=script.name):
                    result = run_script(script.name)
                    self.assertEqual(result.returncode, 2, result.stderr)
                    self.assertEqual(result.stdout, "")
                    if script.name == "lint.py":
                        self.assertIn("usage:", result.stderr)
                        self.assertIn("file_list", result.stderr)
                    else:
                        self.assertIn(f"Usage: python {script.name} ", result.stderr)

    def test_examples_reject_incomplete_fixed_argument_lists(self):
        with example_folder():
            for script, arguments in [
                ("block_diagram.py", ["design.f"]),
                ("cone_dot.py", ["top.out"]),
                ("name_number.py", ["design.f", "top", "8"]),
                ("rename.py", ["design.f", "top", "old"]),
            ]:
                with self.subTest(script=script):
                    result = run_script(script, *arguments)
                    self.assertEqual(result.returncode, 2, result.stderr)
                    self.assertEqual(result.stdout, "")
                    self.assertIn(f"Usage: python {script} ", result.stderr)

    def test_accepted_findings_of_the_lint_script(self):
        accepted = ["--accepted", "accepted.txt"]
        cut = "      left <= ticks;"
        with example_folder():
            source = Path("timer.sv").read_text()
            twice = source.replace("left <= '0;", f"begin\n{cut}\n{cut}\n    end")
            for text, arguments, status, lines in [
                (source, [], 1, [14, 17]),
                (source, [*accepted, "--update"], 0, []),
                (source, accepted, 0, []),
                (f"\n{source}", accepted, 0, []),
                (source.replace("(start)", "(!start)"), accepted, 1, [14]),
                (twice, accepted, 1, [14, 15]),
                (twice, [*accepted, "--update"], 0, []),
                (twice, accepted, 0, []),
                (twice.replace(cut, f"{cut}\n{cut}", 1), accepted, 1, [16]),
                (f"{source} x", accepted, 1, [22]),
            ]:
                Path("timer.sv").write_text(text)
                result = run_script("lint.py", "timer.f", *arguments)
                found = [int(n) for n in re.findall(r",line=(\d+),", result.stdout)]
                self.assertEqual((result.returncode, found, result.stderr), (status, lines, ""))

    def test_cone_of_a_signal_that_is_partly_a_register(self):
        text = """module top (input logic clk, a, b, output logic y, z);
          logic [1:0] v;
          always_ff @(posedge clk) v[0] <= b;
          assign v[1] = a;
          assign y = v[1];
          assign z = ^v;
        endmodule"""
        with example_folder():
            Path("partly.sv").write_text(text)
            for signal, edges in [
                ("top.y", [("top.v[1]", "top.y"), ("top.a", "top.v[1]")]),
                ("top.z", [("top.a", "top.z"), ("top.v[0]", "top.z")]),
            ]:
                result = run_script("cone_dot.py", signal, "partly.sv")
                self.assertEqual(re.findall(r'"(\S+)" -> "(\S+)"', result.stdout), edges)

    def test_block_diagram_names_interface_ports(self):
        text = """interface bus_if; logic d; endinterface
        module source (bus_if bus); assign bus.d = 1'b1; endmodule
        module top; bus_if b (); source s (.bus(b)); endmodule"""
        with example_folder():
            Path("bus.sv").write_text(text)
            Path("bus.f").write_text("bus.sv")
            result = run_script("block_diagram.py", "bus.f", "top")
            self.assertEqual(result.stderr, "not followed: interface top.s.bus\n")

    def test_rename_in_a_library_folder(self):
        with example_folder():
            Path("lib").mkdir()
            Path("t.f").write_text("t.v\n-y lib")
            Path("t.v").write_text("module t (output y); cell_x u (.a(y)); endmodule")
            library = "module cell_x (output a); endmodule\nmodule spare; endmodule"
            Path("lib/cell_x.v").write_text(library)
            result = run_script("rename.py", "t.f", "cell_x", "a", "b")
            self.assertEqual((result.returncode, result.stderr), (0, ""))
            renamed = library.replace("output a", "output b")
            self.assertEqual(Path("lib/cell_x.v").read_text(), renamed)

    def test_links(self):
        for page in [*GUIDE.rglob("*.md"), ROOT / "README.md"]:
            text = page.read_text(encoding="utf-8")
            for target in re.findall(r"\]\(([^)\s]+)\)", text):
                url = "https://github.com/ranaumarnadeem/verilox/"
                path, _, title = target.partition("#")
                file = page
                if path.startswith((f"{url}blob/main/", f"{url}tree/main/")):
                    file = ROOT / path.split("/main/", 1)[1]
                elif ":" in path:
                    continue
                elif path:
                    file = page.parent / path
                self.assertTrue(file.exists(), f"{page.name}: {target}")
                if title:
                    titles = re.findall(r"^#+ (.*)", file.read_text(encoding="utf-8"), re.M)
                    names = [re.sub(r"[^\w -]", "", t.lower()).replace(" ", "-") for t in titles]
                    self.assertIn(title, names, f"{page.name}: {target}")


if __name__ == "__main__":
    unittest.main()
