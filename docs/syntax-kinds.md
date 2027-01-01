| Kind | Example | Nodes directly in it |
|---|---|---|
| `SourceFile` | `module m; endmodule` | Attribute, ConfigDecl, FunctionDecl, ImportDecl, InterfaceDecl, ModuleDecl, PackageDecl, ParamDecl, PrimitiveDecl, TypedefDecl, VerifSkip |
| `Attribute` | `(* cxxrtl_edge = "p" *)` | AttrSpec |
| `AttrSpec` | `keep_hierarchy = "yes"` | expressions |
| `Name` | `reported_at_orig_v_101` |  |
| `EndLabel` | `: comb_blk` |  |
| `ModuleDecl` | `module b (); endmodule : b` | AlwaysConstruct, Attribute, CaseGenerate, ContinuousAssign, DataDecl, DefparamDecl, EndLabel, FinalConstruct, FunctionDecl, GateInstantiation, GenerateRegion, GenvarDecl, IfGenerate, ImportDecl, InitialConstruct, Instantiation, LetDecl, LoopGenerate, Name, NetAlias, NetDecl, NettypeDecl, NonAnsiPortList, ParamDecl, ParamPortList, PortDecl, PortList, SpecifyBlock, TaskDecl, TimeunitDecl, TypedefDecl, VerifSkip |
| `InterfaceDecl` | `interface ifc; logic [3:0] d; endinterface` | AlwaysConstruct, ContinuousAssign, DataDecl, FunctionDecl, Instantiation, ModportDecl, Name, NetDecl, ParamDecl, ParamPortList, PortList, TaskDecl, TypedefDecl |
| `PackageDecl` | `package lp; let twice(x) = x + x; endpackage` | DataDecl, ExportDecl, FunctionDecl, ImportDecl, LetDecl, Name, NettypeDecl, ParamDecl, TypedefDecl |
| `PrimitiveDecl` |  | DataDecl, Name, PortDecl, UdpInitial, UdpPortList, UdpTable |
| `ConfigDecl` | `config second; design work.top; endconfig` |  |
| `ParamPortList` | `#(parameter bit BIG = 0)` | ParamDecl |
| `ParamDecl` | `localparam int C = B + 1` | DataType, ParamAssign |
| `ParamAssign` | `BACK = $bitstoreal(BITS)` | DataType, Name, UnpackedDim, expressions |
| `PortList` | `(bus_if b, bus_if p [2])` | AnsiPort |
| `AnsiPort` | `input logic [15:0] wdata` | Attribute, DataType, InterfacePortType, Name, UnpackedDim, expressions |
| `NonAnsiPortList` | `(.b({a, c}), .f(y))` | NonAnsiPort |
| `NonAnsiPort` | `.p({a, b[2:1]})` | Name, expressions |
| `InterfacePortType` | `req_if.drive` | Name |
| `ImportDecl` | `import first::part_t;` | ImportItem |
| `ImportItem` | `base_pkg::byte_t` | Name |
| `ExportDecl` | `export base_pkg::byte_t;` | ImportItem |
| `DataDecl` | `automatic logic [3:0] k;` | DataType, Declarator |
| `NetDecl` | `wire [1:0] n = {a, en};` | DataType, Declarator, DelayControl, Strength |
| `PortDecl` | `const ref logic [3:0] a;` | DataType, Declarator, InterfacePortType |
| `TypedefDecl` | `typedef nib_t arr_t [3];` | DataType, Name, UnpackedDim |
| `NettypeDecl` | `nettype p::rnet rnet2;` | DataType, Name, expressions |
| `Declarator` | `chosen = pick ? ca : cb` | Name, UnpackedDim, expressions |
| `DataType` | `struct packed {logic a;}` | DataType, EnumType, PackedDim, StructType, TypeName, expressions |
| `TypeName` | `wrap_pkg::byte_t` | ParamValueAssign, ScopedName |
| `StructType` | `struct packed {logic a;}` | StructMember |
| `StructMember` | `struct { int x, y; } Pt;` | Attribute, DataType, Declarator |
| `EnumType` | `enum logic [1:0] {A, B}` | DataType, Enumerator |
| `Enumerator` | `OP_LOAD = 7'h03` | Name, expressions |
| `PackedDim` | `[clogb2(DEPTH)-1:0]` | expressions |
| `UnpackedDim` | `[int'(A[0])]` | expressions |
| `Strength` | `(strong0, strong1)` |  |
| `DelayControl` | `#(1, 2)` | expressions |
| `EventControl` | `@(posedge clk iff !rst)` | expressions |
| `EventExpr` | `posedge clk iff rst == 0` | expressions |
| `ContinuousAssign` | `assign addr = a[AW-1:0];` | AssignItem, DelayControl, Strength |
| `AssignItem` | `always_driven = a[0] & s` | expressions |
| `AlwaysConstruct` | `always @(v[3:2]) y = ^v;` | statements |
| `InitialConstruct` | `initial set[7:4] = 4'd9;` | statements |
| `FinalConstruct` | `final $display("x=%b", x);` | statements |
| `GenvarDecl` | `genvar genblk2;` | Name |
| `GenerateRegion` |  | CaseGenerate, FunctionDecl, IfGenerate, LoopGenerate |
| `LoopGenerate` | `for (genvar i = 0; i < 2; i++) begin logic t; end` | GenvarInit, expressions, statements |
| `IfGenerate` | `if (1) begin logic a; end` | expressions, statements |
| `CaseGenerate` | `case (N) 1: begin : g_one end default: begin : g_many end endcase` | CaseGenerateItem, expressions |
| `CaseGenerateItem` | `default: begin : g_many end` | expressions, statements |
| `GenerateBlock` | `begin : bad logic q; end` | AlwaysConstruct, Attribute, ContinuousAssign, DataDecl, DefparamDecl, FunctionDecl, GateInstantiation, IfGenerate, InitialConstruct, Instantiation, LoopGenerate, Name, NetDecl, ParamDecl, TypedefDecl |
| `GenvarInit` | `genvar c = 0` | Name, expressions |
| `Instantiation` | `bus first (), second ();` | HierInstance, ParamValueAssign, Strength, TypeName |
| `ParamValueAssign` | `#(p::s_t [3:0], D [1:0])` | ArgList, expressions |
| `HierInstance` | `m (.b(i), .q0, .q1, .q2)` | ArgList, Name, UnpackedDim |
| `ArgList` | `(.PATTERN(8'b0000_0?1?))` | NamedArg, OrderedArg, WildcardArg |
| `OrderedArg` | `"data/rtlil_readmem.bin"` | DataType, expressions |
| `NamedArg` | `.d({d[0], load, d[3:2]})` | DataType, Name, expressions |
| `WildcardArg` | `.*` |  |
| `GateInstantiation` | `nand g2[3:0] (z, a, en);` | DelayControl, GateInstance, Strength |
| `NetAlias` | `alias {hi, lo} = c = b;` | expressions |
| `GateInstance` | `(y[0], a[0], a[1], a[2])` | Name, UnpackedDim, expressions |
| `FunctionDecl` | `function void sv_hook(); endfunction` | Attribute, DataDecl, DataType, EndLabel, ImportDecl, LetDecl, Name, ParamDecl, PortDecl, TfPortList, TypedefDecl, statements |
| `TaskDecl` | `task load; r <= a; endtask` | DataDecl, Name, PortDecl, TfPortList, statements |
| `TfPortList` | `(input logic [2:0] from)` | TfPort |
| `TfPort` | `const ref logic [3:0] k` | DataType, Name, UnpackedDim, expressions |
| `DefparamDecl` | `defparam g[K-1].u.W = 5;` | DefparamAssign |
| `DefparamAssign` | `design_top.u.V = 5` | expressions |
| `ModportDecl` | `modport rx (input data);` | ModportItem |
| `ModportItem` | `src (output v, output d)` | ModportPort, Name |
| `ModportPort` | `output .n(r[W-1:W/2])` | Attribute, Name, expressions |
| `TimeunitDecl` | `timeprecision 1ps;` |  |
| `SpecifyBlock` | `specify (posedge CLK => (Q +: D)) = (0.1, 0.1); endspecify` | ParamDecl |
| `UdpPortList` | `(output y, input a, vdd)` |  |
| `UdpTable` | `table 0 : 0; 1 : 1; endtable` | UdpEntry |
| `UdpEntry` | `(01) 0 0 : ? : 0;` |  |
| `UdpInitial` | `initial q = 1'b0;` |  |
| `VerifSkip` | `with (data) { data > 0; }` |  |
| `SeqBlock` | `begin : other x = a; end` | Attribute, DataDecl, EndLabel, ImportDecl, LetDecl, Name, ParamDecl, VerifSkip, statements |
| `ParBlock` | `fork : f_blk join : f_blk` | DataDecl, EndLabel, Name, statements |
| `IfStmt` | `if (!en) disable search;` | expressions, statements |
| `CaseStmt` | `case (sel) 7: y[6] = a; endcase` | CaseItem, expressions |
| `CaseItem` | `2'd0, 2'd1: return 2'd0;` | TaggedPattern, expressions, statements |
| `ForStmt` | `for (j = 0; j < 4; j = j + 1);` | ForInit, expressions, statements |
| `ForInit` | `logic [3:0] i = 14` | DataType, Name, expressions |
| `WhileStmt` | `while ((1 << b) < n) b++;` | expressions, statements |
| `DoWhileStmt` | `do once = a; while (0);` | expressions, statements |
| `RepeatStmt` | `repeat (n) y = y << 1;` | expressions, statements |
| `ForeverStmt` | `forever #10 j++;` | statements |
| `ForeachStmt` | `foreach (m[i]) m[i] <= '0;` | ForeachVars, statements |
| `ForeachVars` | `m[i, , k]` | Name, expressions |
| `ReturnStmt` | `return (0 + 16 + 1) * 5;` | expressions |
| `BreakStmt` | `break;` |  |
| `ContinueStmt` | `continue;` |  |
| `AssignStmt` | `'{q0, q1} <= st'{q1, a};` | DelayControl, EventControl, expressions |
| `ExprStmt` | `$printtimescale(chip);` | expressions |
| `TimingStmt` | `@(a \| b) either = a ^ b;` | Attribute, DelayControl, EventControl, statements |
| `WaitStmt` | `wait (d) waited <= 1'b1;` | expressions, statements |
| `DisableStmt` | `disable arbiter;` | expressions |
| `NullStmt` | `;` |  |
| `LabeledStmt` | `first: if (n > 2) return 20;` | Name, statements |
| `EventTriggerStmt` | `-> done;` | expressions |
| `ProcAssignStmt` | `force u_child.q = 1'b0;` | expressions |
| `NameExpr` | `keep_cond_in_cond` | ScopedName |
| `ScopedName` | `box#(.W(4))::new` |  |
| `MemberExpr` | `g_t'({raw, k, 5'd1}).f.lo` | Name, expressions |
| `SelectExpr` | `P[64'sh8000000000000000]` | ArgList, expressions |
| `CallExpr` | `find(tagged num (8'd60))` | ArgList, Attribute, VerifSkip, WithClause, expressions |
| `SystemCallExpr` | `$ceil(real'(CLK) / BAUD)` | ArgList |
| `LiteralExpr` | `"\n\t\\\"\v\f\a\101\x41"` |  |
| `ParenExpr` | `(V[(V[(V[(0):0]):0]):0])` | expressions |
| `UnaryExpr` | `~(a_n & clear == 0)` | expressions |
| `BinaryExpr` | `$bits(Mode) + $bits(Tag)` | Attribute, expressions |
| `ConditionalExpr` | `1'bx ? 4'b1100 : 4'b1010` | expressions |
| `InsideExpr` | `a inside {a >>> 1, 6'd9}` | expressions |
| `RangeExpr` | `[8'h10 : 8'h1f]` | expressions |
| `ConcatExpr` | `{rotated[0], rotated[1]}` | expressions |
| `ReplicationExpr` | `{2{count[0] & flags[2]}}` | expressions |
| `StreamingExpr` | `{>>{8'h11, 8'h22, 16'h3344}}` | DataType, expressions |
| `AssignPatternExpr` | `'{f: 0, default: a[1:0]}` | PatternItem, expressions |
| `PatternItem` | `1: '{nib_t: b, default: 0}` | DataType, expressions |
| `CastExpr` | `4'(three ^ (three * s))` | DataType, expressions |
| `TypeRefExpr` | `type(bit signed [31:0])` | DataType |
| `TaggedExpr` | `tagged Inner tagged Valid (7)` | Name, expressions |
| `MatchesExpr` | `u matches tagged pair .p` | TaggedPattern, expressions |
| `VarPattern` | `.a` | Name |
| `WildcardPattern` | `.*` |  |
| `TaggedPattern` | `tagged Pair '{2'd3, .l}` | Name, StructPattern, VarPattern |
| `StructPattern` | `'{hi: 2'b1?, lo: .*}` | MemberPattern, VarPattern, expressions |
| `MemberPattern` | `hi: 2'b1?` | Name, WildcardPattern, expressions |
| `NewExpr` | `new i` | ArgList |
| `IncDecExpr` | `count++` | expressions |
| `AssignExpr` | `b = (c = n + 1) * 2` | expressions |
| `MinTypMaxExpr` | `8'd1 : 8'd9 : 8'd3` | expressions |
| `LetDecl` | `let add(x, y) = x + y;` | LetPortList, Name, expressions |
| `LetPortList` | `(logic signed [7:0] v)` | LetPort |
| `LetPort` | `logic signed [7:0] v` | DataType, Name, expressions |
| `WithClause` | `with (int'(item > 4'd1))` | expressions |
