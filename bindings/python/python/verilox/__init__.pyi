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
    "Type",
    "Member",
    "Expr",
    "Driver",
    "Register",
    "Latch",
    "Memory",
    "WritePort",
    "ReadPort",
    "ClockDomain",
    "Crossing",
    "TestIssue",
    "ScanChain",
    "StateMachine",
    "Transition",
    "Rewriter",
]

__version__: str

_Path = Union[str, PathLike[str]]

def compile(
    files: Optional[Sequence[_Path]] = None,
    *,
    texts: Optional[dict[str, str]] = None,
    file_lists: Optional[Sequence[_Path]] = None,
    top: Optional[Sequence[str]] = None,
    libraries: Optional[Sequence[_Path]] = None,
    include_dirs: Optional[Sequence[_Path]] = None,
    defines: Optional[dict[str, Optional[str]]] = None,
    keywords: str = "1800-2023",
    strict: bool = False,
    blackbox_unknown: bool = False,
    expand: bool = True,
) -> Design:
    """Files, then texts, then libraries, are read in order, and a macro
    defined in one is defined in those after it. `texts` has source text that
    is not in a file, by the name that diagnostics give it.

    `file_lists` are lists as other tools read them with `-f`. What they name
    comes before the other arguments, and paths in a list are relative to its
    folder. They may hold `+incdir+DIR`, `+define+NAME=VALUE`, `-I DIR`,
    `-D NAME=VALUE`, `-v LIBRARY`, `--top NAME`, `-f LIST` and environment
    variables; other options are ignored.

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
    data_type: Optional[Type]
    location: Location

@final
class Type:
    """A data type with its dimensions as numbers. `packed` and `unpacked`
    are pairs of the left and right bound, the outermost dimension first.
    `width` counts the bits of all elements, and `str()` gives the text of
    `Signal.type`."""

    kind: str
    name: Optional[str]
    signed: bool
    four_state: bool
    width: int
    packed: list[tuple[int, int]]
    unpacked: list[tuple[int, int]]
    members: list[Member]
    @property
    def enum_values(self) -> dict[str, str]: ...

@final
class Member:
    """A member of a structure or union, whose lowest bit is `lsb`."""

    name: str
    lsb: int
    data_type: Type

@final
class Expr:
    """A value as a tree; `str()` gives its text.

    | `kind` | `operands` | Other attributes |
    |---|---|---|
    | `constant` | | `value`, `None` when it has x or z |
    | `signal` | | `signal`, `path`, `lsb` |
    | `element` of the signal `path` | the position | `signal`, `path` |
    | `select` | the value, the position | |
    | `slice` | the value | `lsb` |
    | `operator` | one or two values | `operator` |
    | `call` | the arguments | `operator`, the name of the function |
    | `concat` | the parts, highest first | |
    | `replicate` | the value | `operator`, such as `{4{}}` |
    | `conditional` | condition, value if true, value if false | |
    | `hold`, the previous value | | |
    | `unknown`, not modeled | what it depends on | |

    `width` is `None` when the value alone does not say it. An operator
    extends operands with fewer bits, with their sign when it is `signed` and
    with zeros otherwise. A comparison extends the narrower side. Everywhere
    else, missing bits are zeros.

    A value can use one of its parts many times, such as the value of a loop
    that uses the one of the step before. Code that follows the operands
    should keep what it found for each `Expr` in a dictionary: equal values
    of a design are equal keys."""

    kind: Literal[
        "constant",
        "signal",
        "element",
        "select",
        "slice",
        "operator",
        "call",
        "concat",
        "replicate",
        "conditional",
        "hold",
        "unknown",
    ]
    operator: Optional[str]
    operands: list[Expr]
    signal: Optional[str]
    path: Optional[str]
    lsb: Optional[int]
    width: Optional[int]
    signed: bool
    value: Optional[int]
    def __eq__(self, other: object, /) -> bool: ...
    def __hash__(self) -> int: ...

@final
class Signal:
    name: str
    path: str
    kind: Literal["net", "var"]
    type: str
    data_type: Type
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
    expr: Optional[Expr]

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
    in `value`, and `expr` is `value` as a tree."""

    signal: str
    path: str
    lsb: int
    width: int
    kind: Literal["comb", "register", "latch", "memory", "initial"]
    origin: Literal["process", "connection", "cell", "memory", "input"]
    value: str
    expr: Expr
    reads: list[str]
    location: Location

@final
class Register:
    """`clock_expr`, `enable_exprs` and `next_expr` are `clock`, `enables` and
    `next` as trees. Resets are a condition and the value loaded;
    `other_resets` are further asynchronous ones, such as a set.

    `nets` hold the value where the design uses it: `signal` itself or, when
    its module only stores what its parent gives it, such as a flip-flop of a
    library, the nets of the parent, lowest bits first."""

    signal: str
    nets: list[str]
    clock: Optional[str]
    edge: Optional[Literal["posedge", "negedge", "edge", "any"]]
    async_reset: Optional[tuple[str, str]]
    other_resets: list[tuple[str, str]]
    sync_reset: Optional[tuple[str, str]]
    enables: list[str]
    next: str
    clock_expr: Optional[Expr]
    enable_exprs: list[Expr]
    next_expr: Expr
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
    """`signal` holds the state: a register or, when its module only stores
    what its parent gives it, a net of the parent."""

    signal: str
    states: list[str]
    reset: Optional[str]
    transitions: list[Transition]

@final
class ClockDomain:
    """The registers and memories that one clock loads. A divided clock is in
    the domain of the register that makes it, a gated clock in that of the
    clock it gates. `clocks` has several bits when logic such as a multiplexer
    joins them or when they were given as the same."""

    clocks: list[str]
    registers: list[str]
    memories: list[str]

@final
class Crossing:
    """Registers and memories `source` of one clock domain that `target` of
    another reads, as data or as asynchronous reset.

    | `protection` | |
    |---|---|
    | `synchronizer` | each bit goes straight into a register that only loads the next one; for a reset, a chain that shifts a constant in |
    | `enable` | loaded only under conditions of the receiving domain, which have to hold it off while it changes |
    | `none` | anything else |

    Bits that are synchronized side by side can still arrive one cycle
    apart."""

    kind: Literal["data", "reset"]
    source: list[str]
    target: list[str]
    source_clocks: list[str]
    target_clocks: list[str]
    protection: Literal["none", "synchronizer", "enable"]

@final
class TestIssue:
    """Registers whose clock or asynchronous reset no top-level input controls
    directly. `source` is where the clock or reset is made."""

    kind: Literal[
        "gated clock", "derived clock", "constant clock", "derived reset", "active reset"
    ]
    source: str
    registers: list[str]

@final
class ScanChain:
    """The bits of registers and latches from `start` to a scan output, in shift
    order. `start` is a top-level input when the chain is `complete`, and
    otherwise the bit where it breaks."""

    start: str
    complete: bool
    bits: list[str]

@final
class Dataflow:
    """The queries take the path of a signal, or bits of it as `signal`
    attributes name them, such as `top.q[3:0]`, `top.table[2]` or
    `top.r.state`. What is unknown raises `KeyError`.

    `fan_in` and `fan_out` follow combinational logic bit by bit and end at
    registers, memories and the ports of a top. They also end at the signals
    in `stop`. They return paths of signals, and with `bits=True` the bits.

    `path` returns the drivers by which a value gets from `source` to
    `target`, the one that reads `source` first: a path with the fewest
    drivers, or `None`. It crosses registers and memories only with
    `registers=True`.

    `with_constants` returns the dataflow while signals or bits have fixed
    values, such as `{"top.test_mode": 1}`: what follows from them is constant
    too, and branches that cannot be taken are gone. Its `diagnostics` stay
    those of the design.

    `clock_crossings` leaves out what comes from top-level inputs, latches and
    black boxes, whose clock is not known. The clocks of each group in `same`
    count as one, such as `[["top.clk", "top.clk_on"]]` for two inputs that
    the same clock drives. Look at `test_issues` and
    `scan_chain` with the test mode and scan enable inputs held active."""

    @property
    def diagnostics(self) -> list[Diagnostic]: ...
    def drivers(self, signal: str) -> list[Driver]: ...
    def readers(self, signal: str) -> list[Driver]: ...
    def fan_in(
        self, signal: str, *, bits: bool = False, stop: Optional[Sequence[str]] = None
    ) -> list[str]: ...
    def fan_out(
        self, signal: str, *, bits: bool = False, stop: Optional[Sequence[str]] = None
    ) -> list[str]: ...
    def path(
        self, source: str, target: str, *, registers: bool = False
    ) -> Optional[list[Driver]]: ...
    def with_constants(self, constants: dict[str, int]) -> Dataflow: ...
    def clock_domains(self, *, same: Sequence[Sequence[str]] = ...) -> list[ClockDomain]: ...
    def clock_crossings(self, *, same: Sequence[Sequence[str]] = ...) -> list[Crossing]: ...
    def test_issues(self) -> list[TestIssue]: ...
    def scan_chain(self, output: str) -> ScanChain: ...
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
