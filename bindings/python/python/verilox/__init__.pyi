# SPDX-License-Identifier: Apache-2.0
# The names declared here are the Python API of verilox. Names that are not
# declared here, and names that start with an underscore, are private.
# String-valued kinds may gain new values in any release.
from os import PathLike
from typing import Literal, Optional, Sequence, Union, final

__all__ = [
    "__version__",
    "compile",
    "Design",
    "Dataflow",
    "Diagnostic",
    "Location",
    "Rtlil",
    "Verilog",
    "Instance",
    "Connection",
    "Port",
    "Signal",
    "Driver",
    "Register",
    "Latch",
    "Memory",
    "WritePort",
    "ReadPort",
    "StateMachine",
    "Transition",
    "Rewriter",
]

__version__: str

_Path = Union[str, PathLike[str]]

def compile(
    files: Sequence[_Path],
    *,
    top: Optional[Sequence[str]] = None,
    libraries: Optional[Sequence[_Path]] = None,
    include_dirs: Optional[Sequence[_Path]] = None,
    defines: Optional[dict[str, Optional[str]]] = None,
    keywords: str = "1800-2023",
    strict: bool = False,
    blackbox_unknown: bool = False,
    expand: bool = True,
) -> Design:
    """Files, then libraries, are read in order, and a macro defined in one
    is defined in those after it.

    With `expand=False` the design holds each module once for each set of
    parameter values, however many instances it has. `instances()` gives
    these modules, which have no parent, each followed by the instances
    inside it. `module` is the path of the module an instance refers to,
    which has its children and drivers. Dataflow needs an expanded design."""


@final
class Diagnostic:
    code: str
    severity: Literal["error", "warning", "note"]
    message: str
    file: str
    line: int
    column: int
    notes: list[str]

@final
class Location:
    """Where a name is declared, an ANSI port declaration or the top module
    starts, or the assignment or procedural block of a driver starts. `str()`
    of a location is `file:line:column`."""

    file: str
    line: int
    column: int

@final
class Rtlil:
    """A construct without an RTLIL form is written as x and has an
    `E-RTLIL-UNSUPPORTED` in `diagnostics`: check them before using `text`."""

    text: str
    diagnostics: list[Diagnostic]

@final
class Verilog:
    """What the output cannot represent has an `E-EMIT-UNSUPPORTED` in
    `diagnostics`: check them before using `text`."""

    text: str
    diagnostics: list[Diagnostic]

@final
class Port:
    name: str
    direction: Literal["input", "output", "inout", "ref", "interface"]
    width: Optional[int]
    location: Location

@final
class Signal:
    name: str
    path: str
    kind: Literal["net", "var"]
    type: str
    width: int
    signed: bool
    location: Location

@final
class Connection:
    """A port, or its position when the connection to a black box does not
    name it, and the value it is connected to in the parent; `None` when it
    is left open."""

    port: str
    value: Optional[str]

@final
class Instance:
    """Reads its attributes from the design when asked for, and keeps the
    design in memory. Lists are built anew on each access.

    `drivers` has what the instance's own assignments and procedural blocks
    drive; `Dataflow.drivers` also follows ports and cells."""

    path: str
    name: str
    definition: str
    kind: Literal["module", "interface", "blackbox"]
    parent: Optional[str]
    children: list[str]
    ports: list[Port]
    signals: list[Signal]
    connections: list[Connection]
    drivers: list[Driver]
    module: Optional[str]
    location: Location
    @property
    def parameters(self) -> dict[str, str]: ...
    @property
    def localparams(self) -> dict[str, str]: ...

@final
class Design:
    """Use a design, and the Instance and Dataflow objects made from it, on
    the thread that compiled it; other threads get an error."""

    @property
    def diagnostics(self) -> list[Diagnostic]: ...
    @property
    def has_errors(self) -> bool: ...
    @property
    def tops(self) -> list[str]: ...
    @property
    def expanded(self) -> bool: ...
    def instances(self) -> list[Instance]: ...
    def instance(self, path: str) -> Optional[Instance]: ...
    def signal(self, path: str) -> Signal: ...
    def to_json(self) -> str: ...
    def to_text(self) -> str: ...
    def emit(self) -> str: ...
    def emit_elaborated(self) -> Verilog: ...
    def emit_rtlil(self) -> Rtlil: ...
    def dataflow(self) -> Dataflow: ...

@final
class Driver:
    """Drives the `width` bits from `lsb` up of the signal at `path`;
    `signal` is that bit range as text. `reads` has the paths of the signals
    in `value`."""

    signal: str
    path: str
    lsb: int
    width: int
    kind: Literal["comb", "register", "latch", "memory", "initial"]
    origin: Literal["process", "connection", "cell", "memory", "input"]
    value: str
    reads: list[str]
    location: Location

@final
class Register:
    signal: str
    clock: Optional[str]
    edge: Optional[Literal["posedge", "negedge", "edge", "any"]]
    async_reset: Optional[tuple[str, str]]
    sync_reset: Optional[tuple[str, str]]
    enables: list[str]
    next: str
    location: Location

@final
class Latch:
    """`intended` when it comes from an `always_latch`."""

    signal: str
    intended: bool
    location: Location

@final
class WritePort:
    """Writes the `width` bits from `lsb` up of the word at `address`."""

    clock: Optional[str]
    edge: Optional[Literal["posedge", "negedge", "edge", "any"]]
    enables: list[str]
    address: str
    lsb: int
    width: int
    data: str

@final
class ReadPort:
    address: str
    target: str
    synchronous: bool

@final
class Memory:
    signal: str
    writes: list[WritePort]
    reads: list[ReadPort]

@final
class Transition:
    source: str
    target: str
    when: list[str]

@final
class StateMachine:
    signal: str
    states: list[str]
    reset: Optional[str]
    transitions: list[Transition]

@final
class Dataflow:
    @property
    def diagnostics(self) -> list[Diagnostic]: ...
    def drivers(self, signal: str) -> list[Driver]: ...
    def readers(self, signal: str) -> list[Driver]: ...
    def fan_in(self, signal: str) -> list[str]: ...
    def fan_out(self, signal: str) -> list[str]: ...
    def registers(self) -> list[Register]: ...
    def latches(self) -> list[Latch]: ...
    def memories(self) -> list[Memory]: ...
    def state_machines(self) -> list[StateMachine]: ...
    def to_json(self) -> str: ...
    def to_text(self) -> str: ...
    def to_dot(self) -> str: ...

@final
class Rewriter:
    def __new__(cls, design: Design) -> Rewriter: ...
    def rename(self, module: str, old: str, new: str) -> None: ...
    def add_port(
        self,
        module: str,
        direction: Literal["input", "output", "inout", "ref"],
        ty: str,
        name: str,
    ) -> None: ...
    def remove_port(self, module: str, name: str) -> None: ...
    def insert(self, module: str, text: str) -> None: ...
    def finish(self) -> list[tuple[str, str]]: ...
