# SPDX-License-Identifier: Apache-2.0
# The names declared here are the Python API of verilox. Names that are not
# declared here, and names that start with an underscore, are private.
# String-valued kinds may gain new values in any release.
from os import PathLike
from typing import Iterator, Literal, Optional, Sequence, Union, final, overload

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
    "Node",
    "Token",
    "Rewriter",
    "Netlist",
    "NetlistModule",
    "NetlistInstance",
    "NetlistPin",
    "NetlistPort",
    "NetlistNet",
    "NetlistBit",
    "NetlistTerminal",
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
    library_dirs: Optional[Sequence[_Path]] = None,
    library_extensions: Optional[Sequence[str]] = None,
    include_dirs: Optional[Sequence[_Path]] = None,
    defines: Union[dict[str, str], dict[str, Optional[str]], None] = None,
    parameters: Union[dict[str, str], dict[str, int], dict[str, Union[str, int]], None] = None,
    keywords: str = "1800-2023",
    strict: bool = False,
    blackbox_unknown: bool = False,
    expand: bool = True,
) -> Design:
    """Reads, elaborates and checks a design. What is wrong with the design is in
    `diagnostics` of the result. Raises `OSError`, such as `FileNotFoundError`,
    when a file cannot be read and `ValueError` for an unknown keyword set.

    `files`, then `texts`, then `libraries` are read in order, and a macro
    defined in one is defined in those after it. Modules and packages can come
    in any order.

    `texts` has source text that is not in a file, by the name that diagnostics
    give it. A text with the path of a file as its name is read in place of that
    file where another argument, a source or a library folder leads to it, and
    as a source when nothing does. The last of several texts for a file counts.

    `file_lists` are lists as other tools read them with `-f`. What they name
    comes before the other arguments, so `defines` can replace a macro of a list.
    Paths in a list are relative to its folder. It may hold `+incdir+DIR`,
    `+define+NAME=VALUE`, `+libext+ENDING`, `-I DIR`, `-D NAME=VALUE`,
    `-v LIBRARY`, `-y DIR`, `--top NAME`, `-G NAME=VALUE`, `-f LIST` and
    environment variables; other options are ignored.

    `top` names the top modules, instead of those that a list names. The default
    is every module of `files` and `texts` that no other module instantiates.

    `libraries` are files whose modules resolve instances and are never tops.
    A module, interface or package that no file defines is read from the file
    of its name in the first of `library_dirs` that has one, with an ending of
    `library_extensions`, by default `.v` or `.sv`.

    `parameters` sets parameters: a plain name is one of the top modules, a
    path such as `u_core.g[1].DEPTH` one of an instance below them. A value is
    a number or the text of a constant expression, so a string has quotes in
    it: `{"WIDTH": 16, "MODE": '"fast"'}`.

    A file is included from the folder of the file that includes it or from
    `include_dirs`. `defines` has macros with their text, `None` for no text.

    `keywords` is the version of the reserved words: `1364-1995`, `1364-2001`,
    `1364-2001-noconfig`, `1364-2005`, `1800-2005`, `1800-2009`, `1800-2012`,
    `1800-2017` or `1800-2023`. With `strict=True` verification constructs, which
    are otherwise skipped with a warning, are errors. With `blackbox_unknown=True`
    an instance of an undefined module is a cell of unknown contents instead of an
    error.

    With `expand=False` the design holds each module once for each set of
    parameter values, however many instances it has. `instances()` gives
    these modules, which have no parent, each followed by the instances
    inside it. `module` is the path of the module an instance refers to,
    which has its children and drivers. Dataflow needs an expanded design."""


@final
class Diagnostic:
    """A finding and its place in the source. `code` stays the same between
    releases, the words of `message` may not. `notes` say more, such as the
    macro that the place is in. `str()` gives all of it as text."""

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
    """A design in RTLIL. A construct without an RTLIL form is written as x and
    has an `E-RTLIL-UNSUPPORTED` in `diagnostics`: check them before using
    `text`."""

    text: str
    diagnostics: list[Diagnostic]

@final
class Verilog:
    """An elaborated design in Verilog. What the output cannot represent has an
    `E-EMIT-UNSUPPORTED` in `diagnostics`: check them before using `text`."""

    text: str
    diagnostics: list[Diagnostic]

@final
class Port:
    """A port of an instance. `width` counts the bits of all elements; an
    interface port has neither `width` nor `data_type`."""

    name: str
    direction: Literal["input", "output", "inout", "ref", "interface"]
    width: Optional[int]
    data_type: Optional[Type]
    attributes: dict[str, str]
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
    def enum_values(self) -> dict[str, str]:
        """Constants of an enumeration and their values, in the order of the
        declaration."""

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
    else, missing bits are zeros. An `element` or a `select` is `signed` when
    its position is a signed number of the position's width.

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
    """A net or variable of an instance. `path` starts at the top, `type` is the
    text of `data_type`, and `width` counts the bits of all elements."""

    name: str
    path: str
    kind: Literal["net", "var"]
    type: str
    data_type: Type
    width: int
    signed: bool
    attributes: dict[str, str]
    location: Location

@final
class Connection:
    """What a port of an instance is connected to in the parent. `value` is
    `None` when the port is left open. `port` is the position of the connection
    when one to a black box does not name its port.

    The value of an interface port is the path of the interface instance, with
    the modport when one is named: `top.bus.slave`. `interfaces` has the path
    alone, one for each element of an array of ports, and is empty for other
    ports. `expr` is `unknown` there."""

    port: str
    value: Optional[str]
    expr: Optional[Expr]
    interfaces: list[str]
    modport: Optional[str]

@final
class Instance:
    """An instance of a module or interface, or a cell of unknown contents. It
    reads its attributes from the design when asked for, and keeps the design in
    memory. Lists are built anew on each access.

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
    def parameters(self) -> dict[str, str]:
        """Parameters that can be set from outside, with their values as text, in
        the order of the declaration."""

    @property
    def localparams(self) -> dict[str, str]:
        """Local parameters, with their values as text, in the order of the
        declaration."""

    @property
    def attributes(self) -> dict[str, str]:
        """Attributes of the instantiation, with their values as text."""

    @property
    def module_attributes(self) -> dict[str, str]:
        """Attributes of the module, with their values as text."""

@final
class Design:
    """A design that `compile` has read and elaborated. Paths start at a top,
    such as `top.u_fifo.count`."""

    @property
    def diagnostics(self) -> list[Diagnostic]:
        """What reading and elaborating the design found. `Dataflow.diagnostics`
        has what the analysis of its logic finds."""

    @property
    def has_errors(self) -> bool:
        """Whether one of `diagnostics` is an error."""

    @property
    def tops(self) -> list[str]:
        """Paths of the top instances."""

    @property
    def expanded(self) -> bool:
        """Whether the design holds every instance; see `expand` of `compile`."""

    def instances(self) -> list[Instance]:
        """Every instance, parents before children."""

    def instance(self, path: str) -> Optional[Instance]:
        """The instance at a path, or `None` when there is none."""

    def signal(self, path: str) -> Signal:
        """The signal at a path, such as `top.u0.y`. Raises `KeyError` when there
        is none."""

    def syntax(self) -> list[Node]:
        """The syntax tree of each source and library file, in the order they were
        read: its root, of the kind `SourceFile`. An included file is part of the
        tree of the file that includes it."""

    def to_json(self) -> str:
        """The elaborated design as JSON."""

    def to_text(self) -> str:
        """The elaborated design as text to read."""

    def emit(self) -> str:
        """The sources without the libraries as normalized Verilog: macros
        expanded, comments left out, one statement per line."""

    def emit_elaborated(self) -> Verilog:
        """The elaborated design in Verilog: one module per set of parameter
        values, with generate blocks flattened."""

    def emit_rtlil(self, *, src: bool = False) -> Rtlil:
        """The elaborated design in RTLIL, which Yosys reads with `read_rtlil`.
        With `src`, every module, signal, cell and process has its place in the
        source as attribute `src`, which Yosys shows in its messages."""

    def netlist(self) -> Netlist:
        """The design as modules of nets and instances, to edit and to write as
        Verilog. It is a copy: changes to it do not reach the design. Raises
        `ValueError` when the design has errors."""

    def dataflow(self) -> Dataflow:
        """Analyzes what drives each signal. Raises `ValueError` when the design
        was compiled with `expand=False`."""

@final
class Driver:
    """What drives the `width` bits from `lsb` up of the signal at `path`;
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
    """A register that holds the `width` bits from `lsb` up of the signal at
    `path`; `signal` is that bit range as text.

    `clock_expr`, `enable_exprs` and `next_expr` are `clock`, `enables` and
    `next` as trees. Resets are a condition and the value loaded;
    `other_resets` are further asynchronous ones, such as a set.

    `nets` hold the value where the design uses it: `signal` itself or, when
    its module only stores what its parent gives it, such as a flip-flop of a
    library, the nets of the parent, lowest bits first."""

    signal: str
    path: str
    lsb: int
    width: int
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
    """A latch that holds the `width` bits from `lsb` up of the signal at `path`;
    `signal` is that bit range as text. `intended` when it comes from an
    `always_latch`."""

    signal: str
    path: str
    lsb: int
    width: int
    intended: bool
    location: Location

@final
class WritePort:
    """Writes the `width` bits from `lsb` up of the word at `address` while every
    condition in `enables` holds. `element` names the bits written, also in an
    array of several dimensions, as in `top.m[1][top.i]`."""

    clock: Optional[str]
    edge: Optional[Literal["posedge", "negedge", "edge", "any"]]
    enables: list[str]
    address: str
    lsb: int
    width: int
    data: str
    element: str

@final
class ReadPort:
    """Reads the word at `address` for the signal `target`, on a clock edge when
    `synchronous`. `element` names the bits read."""

    address: str
    target: str
    synchronous: bool
    element: str

@final
class Memory:
    """An unpacked array that clocked logic writes at a run-time index, and the
    ports that write and read it."""

    signal: str
    writes: list[WritePort]
    reads: list[ReadPort]

@final
class Transition:
    """A change from the state `source` to the state `target`, which happens
    while every condition in `when` holds. A state that stays the same has no
    transition."""

    source: str
    target: str
    when: list[str]

@final
class StateMachine:
    """A register that moves between constant states. `signal` holds the state:
    the register or, when its module only stores what its parent gives it, a net
    of the parent. `reset` is `None` when no reset sets the state."""

    signal: str
    states: list[str]
    reset: Optional[str]
    transitions: list[Transition]

@final
class ClockDomain:
    """The registers and memories that one clock loads. A divided clock is in
    the domain of the register that makes it, a gated clock in that of the
    clock it gates. `clocks` has several bits when a multiplexer or gates
    choose between them, when nothing tells which operand of a gate is the
    clock, or when they were given as the same."""

    clocks: list[str]
    registers: list[str]
    memories: list[str]

@final
class Crossing:
    """Registers and memories `source` of one clock domain that `target` of
    another reads, as data or as asynchronous reset. What gates or selects the
    clock of `target` counts as data.

    | `protection` | |
    |---|---|
    | `synchronizer` | each bit goes straight into a register that only loads the next one; for a reset, a chain of two or more that shifts a constant in |
    | `skewed` | as `synchronizer`, but several bits cross that are of the same signal, or that one register loads although one of them makes the next value of another, and are not seen to hold a number in Gray code, so those that change together can arrive a cycle apart |
    | `enable` | loaded only under conditions of the receiving domain, which have to hold it off while it changes |
    | `none` | anything else |"""

    kind: Literal["data", "reset"]
    source: list[str]
    target: list[str]
    source_clocks: list[str]
    target_clocks: list[str]
    protection: Literal["none", "synchronizer", "skewed", "enable"]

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
    """What drives each signal of a design, and what follows from it.

    A signal is given by its path, or bits of it as `signal` attributes name
    them, such as `top.q[3:0]`, `top.table[2]` or `top.r.state`. A name that is
    not in the design raises `KeyError`."""

    @property
    def diagnostics(self) -> list[Diagnostic]:
        """Lint of the logic: multiple drivers, latches, combinational loops,
        races, undriven and unused signals, and what could not be followed."""

    def drivers(self, signal: str) -> list[Driver]:
        """What drives a signal, one driver for each range of bits that is driven
        apart."""

    def readers(self, signal: str) -> list[Driver]:
        """Drivers whose value reads a signal."""

    def fan_in(
        self, signal: str, *, bits: bool = False, stop: Optional[Sequence[str]] = None
    ) -> list[str]:
        """What a signal depends on through combinational logic: top-level inputs,
        registers, memories and undriven signals. The logic is followed bit by
        bit, and also ends at the signals in `stop`. The result has the paths of
        signals, or with `bits=True` their bits."""

    def fan_out(
        self, signal: str, *, bits: bool = False, stop: Optional[Sequence[str]] = None
    ) -> list[str]:
        """The top-level outputs, registers and memories that a signal reaches
        through combinational logic. A clock reaches the registers it loads.
        `bits` and `stop` are those of `fan_in`."""

    def path(
        self, source: str, target: str, *, registers: bool = False
    ) -> Optional[list[Driver]]:
        """The drivers by which a value gets from `source` to `target`, the one
        that reads `source` first: a path with the fewest drivers, or `None`. It
        crosses registers and memories only with `registers=True`, but can end
        at one without."""

    def with_constants(self, constants: dict[str, int]) -> Dataflow:
        """The dataflow while signals or bits have fixed values, such as
        `{"top.test_mode": 1}`: what follows from them is constant too, and
        branches that cannot be taken are gone. Its `diagnostics` stay those of
        the design. Raises `ValueError` when a value does not fit its bits."""

    def clock_domains(self, *, same: Sequence[Sequence[str]] = ...) -> list[ClockDomain]:
        """The registers and memories that each clock loads. The clocks of each
        group in `same` count as one, such as `[["top.clk", "top.clk_on"]]` for
        two inputs that the same clock drives. A bit that is named is a clock,
        also alone in its group, when a gate has several inputs that could be
        one."""

    def clock_crossings(self, *, same: Sequence[Sequence[str]] = ...) -> list[Crossing]:
        """What gets from the registers of one clock domain to those of another,
        and how it is protected. `same` is that of `clock_domains`. Left out is
        what comes from top-level inputs, latches and black boxes, whose clock is
        not known."""

    def test_issues(self) -> list[TestIssue]:
        """Registers whose clock or reset a scan test cannot control. Ask with the
        test mode and scan enable inputs held active by `with_constants`."""

    def scan_chain(self, output: str) -> ScanChain:
        """The registers through which a value gets to a scan output. Ask with the
        scan enable input held active by `with_constants`."""

    def registers(self) -> list[Register]:
        """The registers, with their clocks, resets and enables."""

    def latches(self) -> list[Latch]:
        """The latches, intended or not."""

    def memories(self) -> list[Memory]:
        """The memories, with their ports."""

    def state_machines(self) -> list[StateMachine]:
        """The state machines among the registers."""

    def to_json(self) -> str:
        """The dataflow as JSON."""

    def to_text(self) -> str:
        """The dataflow as text to read."""

    def to_dot(self) -> str:
        """The graph of all signals in Graphviz DOT."""

@final
class Node:
    """A construct in the source, such as a module or an expression, as it is
    written: parameters keep their names and generate loops are not unrolled. Macros
    are expanded, and text that `ifdef` leaves out has no nodes. `kind` is the name
    of the construct. `text` has one space where the source has spaces or comments.
    Two nodes are equal when they are the same place in the same design."""

    kind: str
    text: str
    def __eq__(self, other: object, /) -> bool: ...
    def __hash__(self) -> int: ...
    @property
    def name(self) -> Optional[str]:
        """The name that the node declares or connects, such as that of a module, a
        signal, an instance or a port, without the backslash of an escaped one."""

    @property
    def location(self) -> Location:
        """The first token, or for the root the start of the file."""

    @property
    def end(self) -> Location:
        """The place after the last token."""

    @property
    def parent(self) -> Optional[Node]:
        """The node around this one, or `None` for the root."""

    @property
    def children(self) -> list[Node]:
        """The nodes directly in this one, in source order."""

    def child(self, kind: str) -> Optional[Node]:
        """The first of `children` with a kind. Raises `ValueError` when there is no
        such kind."""

    def walk(self, *kinds: str) -> Iterator[Node]:
        """The node and all nodes below it in source order, or only those of the
        given kinds. Raises `ValueError` when there is no such kind."""

    def tokens(self, *, trivia: bool = False) -> list[Token]:
        """The tokens of the node in source order. With `trivia` also the text
        between them: spaces, comments, directives, macro uses and what `ifdef`
        leaves out."""

@final
class Token:
    """A word, number, symbol or comment in the source. `parent` is the node it is
    directly in. Of a token that a macro use stands for, `location` is where its
    text is written, `macro` the name of the macro and `macro_location` the place of
    the use. For a macro used in another one these are those of the outer one."""

    kind: Literal[
        "keyword",
        "identifier",
        "system",
        "number",
        "string",
        "symbol",
        "comment",
        "space",
        "directive",
        "inactive",
        "macro",
        "other",
    ]
    text: str
    location: Location
    parent: Node
    macro: Optional[str]
    macro_location: Optional[Location]
    def __eq__(self, other: object, /) -> bool: ...
    def __hash__(self) -> int: ...

@final
class Rewriter:
    """Edits to the source files of a design that keep formatting and comments.
    Every edit is checked against the design as it was compiled. One that is
    refused raises `ValueError` and records nothing."""

    def __new__(cls, design: Design) -> Rewriter: ...
    def rename(self, module: str, old: str, new: str) -> None:
        """Renames `old`, which `module` declares, and every reference to it. For a
        port or parameter that includes the connections of instances."""

    def add_port(
        self,
        module: str,
        direction: Literal["input", "output", "inout", "ref"],
        ty: str,
        name: str,
    ) -> None:
        """Adds a port in the style of the header. `ty` is the text of its data
        type, such as `logic [7:0]`, or empty. Instances are not changed."""

    def remove_port(self, module: str, name: str) -> None:
        """Removes a port with its declaration and its connections by name. Uses in
        the module stay."""

    def insert(self, module: str, text: str) -> None:
        """Adds declarations, assignments, instances or other items before the end
        of `module`."""

    def replace(self, node: Node, text: str) -> None:
        """Puts `text` in place of a node of `Design.syntax()`: an expression, a
        statement, a data type, an item of a module, interface, package or
        generate block, or a declaration in a block, function or task. The text is
        one of the same sort; several items or declarations can take the place of
        one, and an empty text removes it. An expression gets parentheses where the
        operators around it need them. Comments in the node go with it. Names in the
        text are not checked: compile the result."""

    def finish(self) -> list[tuple[str, str]]:
        """The path and the new text of every changed file. Writes nothing, and
        leaves the rewriter without edits. When a file is not UTF-8, two edits
        change the same text or a replacement breaks the syntax it raises
        `ValueError` and keeps them."""

_Bit = Union[NetlistBit, Literal["0", "1", "x", "z"], None]
_Connected = Union[
    NetlistNet, NetlistBit, int, str, None, Sequence[Union[NetlistNet, NetlistBit, int, str, None]]
]

@final
class Netlist:
    """The modules of a design as nets and instances, each held once for all its
    instances. `Design.netlist()` makes one from a design, `Netlist()` an empty
    one. Its modules, nets and instances can be edited, and `verilog()` writes
    the result. An edit that breaks a rule raises `ValueError` and changes
    nothing."""

    def __new__(cls) -> Netlist: ...

    @property
    def diagnostics(self) -> list[Diagnostic]:
        """Constructs that the text of a module does not keep."""

    @property
    def modules(self) -> list[NetlistModule]:
        """The modules. Those of a design are in an order from the top down."""

    @property
    def tops(self) -> list[NetlistModule]:
        """The modules that no other one instantiates."""

    def module(self, name: str) -> NetlistModule:
        """The module named `name`. Raises `KeyError` when there is none."""

    def add_module(self, name: str) -> NetlistModule:
        """Adds an empty module."""

    def set_direction(
        self, cell: str, pin: str, direction: Literal["input", "output", "inout"]
    ) -> None:
        """Tells the direction of a pin of a cell that the netlist does not define:
        `input`, `output` or `inout`. It holds for all instances of the cell."""

    def read_liberty(self, path: _Path) -> None:
        """Reads the directions of pins from a cell library, a Liberty file, as
        `set_direction` tells them one by one. Cells that the netlist defines keep
        those of their ports. Raises `OSError` when the file cannot be read, and
        `ValueError` when it is no library or an output is connected to a constant."""

    def keep_only(self, tops: Sequence[NetlistModule]) -> None:
        """Removes every module but `tops` and those below them."""

    def copy(self) -> Netlist:
        """A copy to edit apart from this one."""

    def verilog(self) -> str:
        """The netlist as Verilog."""

@final
class NetlistModule:
    """A module of a netlist. Two are equal when they are the same module of the
    same netlist."""

    @property
    def name(self) -> str:
        """Name. Setting it renames the module, in its instances too."""

    @name.setter
    def name(self, value: str, /) -> None: ...

    @property
    def is_text(self) -> bool:
        """Whether the module is held as text as a whole, because it has interface
        ports, for example. It has ports only and cannot be edited."""

    @property
    def attributes(self) -> dict[str, Optional[str]]:
        """Attributes of the definition with their values as Verilog text, `None` for
        one without a value."""

    @property
    def ports(self) -> list[NetlistPort]:
        """The ports in declaration order."""

    @property
    def nets(self) -> list[NetlistNet]:
        """The nets, those of the ports among them."""

    def instances(self, cell: Optional[str] = None) -> list[NetlistInstance]:
        """The instances, or only those of the module or cell named `cell`."""

    @property
    def assigns(self) -> list[tuple[list[_Bit], list[_Bit]]]:
        """The assignments between nets: what is driven and what drives it, the lowest
        bit first."""

    @property
    def logic(self) -> list[str]:
        """What the module does besides connecting nets and instances, each item as
        Verilog: assignments that compute something, `always` blocks and so on."""

    def net(self, name: str) -> NetlistNet:
        """The net named `name`. Raises `KeyError` when there is none."""

    def instance(self, name: str) -> NetlistInstance:
        """The instance named `name`. Raises `KeyError` when there is none."""

    def add_net(self, name: str, width: int = 1) -> NetlistNet:
        """Adds a net of `width` bits."""

    def add_port(
        self, name: str, direction: Literal["input", "output", "inout"], width: int = 1
    ) -> NetlistNet:
        """Adds a port, which is the net of that name. The instances of the module
        leave it open."""

    def remove_port(self, name: str) -> None:
        """Makes a port a plain net. The instances of the module lose the pin."""

    def rename_port(self, old: str, new: str) -> None:
        """Gives a port and its net another name, in the instances of the module too."""

    def add_instance(self, cell: str, name: str) -> NetlistInstance:
        """Adds an instance of `cell`: a module of the netlist, a gate such as `nand`,
        or else a cell that the netlist does not define. Its pins are open."""

    def add_assign(self, target: _Connected, value: _Connected) -> None:
        """Adds the assignment of `value` to `target`, each written as for
        `NetlistInstance.connect`."""

    def remove_assign(self, index: int) -> None:
        """Removes the assignment at `index` of `assigns`."""

    def flatten(self) -> None:
        """Replaces every instance by what is in it, down to the cells. The net `n` in
        the instance `u` becomes `u.n`. An instance stays when its module is held as
        text, or when logic in it names something by a path or an `inout` port that is
        not connected to one net."""

    def uniquify(self) -> None:
        """Gives every instance below the module a module of its own. The others than
        the first get copies named `name_1`, `name_2` and so on."""

    def remove(self) -> None:
        """Removes the module, which no instance may use."""
    def __eq__(self, other: object, /) -> bool: ...
    def __hash__(self) -> int: ...

@final
class NetlistInstance:
    """An instance in a module of a netlist. Two are equal when they are the same
    instance."""

    @property
    def name(self) -> str:
        """Name. Setting it renames the instance."""

    @name.setter
    def name(self, value: str, /) -> None: ...

    @property
    def range(self) -> Optional[tuple[int, int]]:
        """The range of an array of cells that the design does not define, else `None`.
        The pins of an array have the bits of all elements, or those that the
        elements share."""

    @property
    def cell(self) -> str:
        """Name of the module, gate or undefined cell that it is an instance of.
        Setting it swaps the cell. The connections stay, so the new one needs a port
        of the same name and width for each connected pin."""

    @cell.setter
    def cell(self, value: str, /) -> None: ...

    @property
    def module(self) -> Optional[NetlistModule]:
        """The module of the netlist that it is an instance of, `None` for a gate and
        for a cell that the netlist does not define."""

    @property
    def parent(self) -> NetlistModule:
        """The module that the instance is in."""

    @property
    def parameters(self) -> dict[str, str]:
        """Parameters with their values as Verilog text, for a cell that the netlist
        does not define. `$1` is the first one given by position."""

    @property
    def attributes(self) -> dict[str, Optional[str]]:
        """Attributes of the instantiation with their values as Verilog text, `None`
        for one without a value."""

    @property
    def pins(self) -> list[NetlistPin]:
        """The pins, in the order of the ports of a module. A gate has the pins `0`,
        `1` and so on."""

    def pin(self, name: str) -> NetlistPin:
        """The pin named `name`. Raises `KeyError` when there is none."""

    def connect(self, pin: str, value: _Connected) -> None:
        """Connects a pin to a net, a bit, a constant (`0`, `1`, `"x"`, `"z"`), or a
        list of these with the lowest bit first, in which `None` leaves a bit open.
        A cell that the netlist does not define gets the pin when it has none of
        that name."""

    def disconnect(self, pin: str) -> None:
        """Leaves a pin open."""

    def set_parameter(self, name: str, value: Union[str, int, None]) -> None:
        """Sets a parameter to a number or a value written as in Verilog, or removes it
        with `None`. Only cells that the netlist does not define have some."""

    def flatten(self) -> None:
        """Replaces the instance by what is in its module, with the name of the
        instance and a dot in front of each name."""

    def make_unique(self) -> NetlistModule:
        """Gives the instance a module that no other instance has, to edit it alone:
        its own one, or a copy."""

    def remove(self) -> None:
        """Removes the instance with its connections."""

    def remove_buffer(self, input: str, output: str) -> None:
        """Removes the instance and connects the loads of `output` to what `input` is
        connected to. The function of the cell is not checked, and pins of unknown
        direction count as loads."""
    def __eq__(self, other: object, /) -> bool: ...
    def __hash__(self) -> int: ...

@final
class NetlistPin:
    """A pin of an instance in a netlist. `direction` is `None` when it is not
    known. `bits` has what each bit is connected to, the lowest first: a
    `NetlistBit`, a constant as `0`, `1`, `x` or `z`, or `None`."""

    name: str
    direction: Optional[Literal["input", "output", "inout"]]
    bits: list[_Bit]

@final
class NetlistPort:
    """A port of a module in a netlist. `net` is the net inside, `None` in a module
    held as text."""

    name: str
    direction: str
    width: int
    net: Optional[NetlistNet]

@final
class NetlistNet:
    """A net of a module in a netlist. `net[0]` is its lowest bit, whatever its
    declared range is, and `net[4:8]` a list of bits. `len()` is the width. Two
    are equal when they are the same net."""

    @property
    def name(self) -> str:
        """Name. Setting it renames the net; that of a port has `rename_port`."""

    @name.setter
    def name(self, value: str, /) -> None: ...

    @property
    def width(self) -> int:
        """Number of bits."""

    @property
    def parent(self) -> NetlistModule:
        """The module that the net is in."""

    @property
    def attributes(self) -> dict[str, Optional[str]]:
        """Attributes of the declaration with their values as Verilog text, `None` for
        one without a value."""

    @property
    def drivers(self) -> list[NetlistTerminal]:
        """What drives the bits of the net."""

    @property
    def loads(self) -> list[NetlistTerminal]:
        """What reads the bits of the net."""

    @property
    def unknown(self) -> list[NetlistTerminal]:
        """Pins on the net whose direction is not known, see `Netlist.set_direction`,
        and logic that can do both."""

    def insert_buffer(
        self,
        buffer: NetlistInstance,
        input: str,
        output: str,
        *,
        loads: Optional[Sequence[NetlistTerminal]] = None,
    ) -> NetlistNet:
        """As `NetlistBit.insert_buffer`, for a net of one bit."""

    def remove(self) -> None:
        """Removes the net, which nothing may be connected to."""

    @overload
    def __getitem__(self, key: int, /) -> NetlistBit: ...
    @overload
    def __getitem__(self, key: slice, /) -> list[NetlistBit]: ...
    def __len__(self) -> int: ...
    def __eq__(self, other: object, /) -> bool: ...
    def __hash__(self) -> int: ...

@final
class NetlistBit:
    """A bit of a net. `index` counts from the lowest bit. `str()` gives it with
    the index of its declaration, as in Verilog."""

    index: int

    @property
    def net(self) -> NetlistNet:
        """The net."""

    @property
    def drivers(self) -> list[NetlistTerminal]:
        """What drives the bit."""

    @property
    def loads(self) -> list[NetlistTerminal]:
        """What reads the bit."""

    @property
    def unknown(self) -> list[NetlistTerminal]:
        """Pins on the bit whose direction is not known, see `Netlist.set_direction`,
        and logic that can do both."""

    def insert_buffer(
        self,
        buffer: NetlistInstance,
        input: str,
        output: str,
        *,
        loads: Optional[Sequence[NetlistTerminal]] = None,
    ) -> NetlistNet:
        """Puts an instance between the bit and its loads, or only those in `loads`.
        Its pins `input` and `output` have one bit and are open. Gives the new net,
        named after the instance and its output. A port cannot move, and neither can
        logic that uses a net of several bits: when one is among the loads,
        everything else on the bit moves to the new net instead. Raises `ValueError`
        without `loads` when the direction of a pin on the bit is not known."""
    def __eq__(self, other: object, /) -> bool: ...
    def __hash__(self) -> int: ...

@final
class NetlistTerminal:
    """Something that a bit of a net is connected to. `kind` is `pin`, `port`,
    `assign` or `logic`. `name` is that of the pin or port, `instance` the
    instance of the pin. `bit` counts in the pin, port or side of the assignment,
    and for logic in the net. `assign` is the index in `NetlistModule.assigns`,
    `logic` that in `NetlistModule.logic`."""

    kind: Literal["pin", "port", "assign", "logic"]
    name: Optional[str]
    instance: Optional[NetlistInstance]
    bit: int
    assign: Optional[int]
    logic: Optional[int]
    def __eq__(self, other: object, /) -> bool: ...
    def __hash__(self) -> int: ...
