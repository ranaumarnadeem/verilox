# Diagnostics

Every diagnostic has a stable code: `E-` for errors, `W-` for warnings and
`N-` for notes. Messages are lowercase and name the construct. Each entry
below shows a test fixture that produces the code and what verilox reports
for it. Positions are `line:col` in the fixture.

This file is generated from the fixtures and their snapshots by
`crates/verilox-testkit/tests/diagnostics_doc.rs`.

## `E-MACRO-UNDEFINED`

Use of an undefined macro, error.

Example, `tests/fixtures/preprocess/error_undefined_macro.sv`:

```systemverilog
module m;
  logic [`NOT_DEFINED-1:0] x;
endmodule
```

Reports:

```text
E-MACRO-UNDEFINED 7:10 undefined macro 'NOT_DEFINED'
```

## `E-MACRO-ARGS`

Wrong number of macro arguments, or unterminated argument list, error.

Example, `tests/fixtures/preprocess/error_macro_arg_count.sv`:

```systemverilog
`define ADD(a, b) ((a) + (b))
module m;
  localparam int P = `ADD(1, 2, 3);
endmodule
```

Reports:

```text
E-MACRO-ARGS 8:22 macro 'ADD' takes 2 arguments, 3 given
```

## `E-MACRO-RECURSION`

Macro expands to itself, error.

Example, `tests/fixtures/preprocess/error_macro_recursion.sv`:

```systemverilog
`define LOOP `LOOP + 1
module m;
  localparam int P = `LOOP;
endmodule
```

Reports:

```text
E-MACRO-RECURSION 6:14 macro 'LOOP' expands to itself
  note: 8:22 in expansion of macro 'LOOP'
```

## `W-MACRO-REDEFINED`

Macro redefined; last definition wins, warning.

Example, `tests/fixtures/preprocess/define_redefine.sv`:

```systemverilog
`define W 4
`define W 8
module m (output logic [`W-1:0] y);
  assign y = '0;
endmodule
```

Reports:

```text
W-MACRO-REDEFINED 7:9 macro 'W' redefined
  note: 6:9 previous definition
```

## `E-INCLUDE-CYCLE`

Recursive `include without a guard, error.

Example, `tests/fixtures/preprocess/error_include_cycle.sv`:

```systemverilog
`include "cycle_a.svh"
module m;
endmodule
```

Reports:

```text
E-INCLUDE-CYCLE preprocess/inc/cycle_b.svh:1:1 recursive `include of 'cycle_a.svh' (preprocess/inc/cycle_a.svh -> preprocess/inc/cycle_b.svh -> preprocess/inc/cycle_a.svh)
```

## `E-INCLUDE-NOT-FOUND`

Include file not found on the search path, error.

Example, `tests/fixtures/preprocess/error_include_not_found.sv`:

```systemverilog
`include "does_not_exist.svh"
module m;
endmodule
```

Reports:

```text
E-INCLUDE-NOT-FOUND 6:1 cannot find include file 'does_not_exist.svh' (searched: preprocess)
```

## `E-UNTERMINATED-CONDITIONAL`

`ifdef without `endif, error.

Example, `tests/fixtures/preprocess/error_unterminated_ifdef.sv`:

```systemverilog
module m;
endmodule
`ifdef SOMETHING
module n;
endmodule
```

Reports:

```text
E-UNTERMINATED-CONDITIONAL 8:1 `ifdef without a matching `endif
```

## `E-STRAY-DIRECTIVE`

`else, `elsif or `endif without `ifdef, error.

Example, `tests/fixtures/preprocess/error_stray_endif.sv`:

```systemverilog
module m;
endmodule
`endif
```

Reports:

```text
E-STRAY-DIRECTIVE 8:1 `endif without a matching `ifdef
```

## `E-BAD-DIRECTIVE`

Malformed compiler directive, error.

Example, `tests/fixtures/preprocess/error_bad_directive.sv`:

```systemverilog
`default_nettype bogus
`timescale 1ns / 10ns
module m (input logic a, output logic y);
  assign y = a;
endmodule
```

Reports:

```text
E-BAD-DIRECTIVE 6:1 `default_nettype expects a net type or none
E-BAD-DIRECTIVE 7:1 `timescale precision is coarser than its unit
```

## `N-PRAGMA-UNKNOWN`

Unknown `pragma ignored, note.

Example, `tests/fixtures/preprocess/pragma_directive.sv`:

```systemverilog
`pragma verilox_unknown_pragma value
module m;
endmodule
```

Reports:

```text
N-PRAGMA-UNKNOWN 5:9 unknown pragma 'verilox_unknown_pragma' ignored
```

## `E-RESETALL`

`resetall inside a design element, error.

Example, `tests/fixtures/parse/error_resetall_in_module.sv`:

```systemverilog
`resetall
module m;
`resetall
  wire w;
endmodule
`resetall
module n;
endmodule
```

Reports:

```text
E-RESETALL 8:1 `resetall inside a design element
```

## `E-TRANSLATE-OFF`

translate_off comment without a matching translate_on before the end of the file, error.

Example, `tests/fixtures/preprocess/error_translate_off_open.sv`:

```systemverilog
module m (input logic a, output logic y);
  assign y = a;
endmodule
// synthesis translate_off
module sim_only;
endmodule
```

Reports:

```text
E-TRANSLATE-OFF 9:1 translate_off without a matching translate_on; the rest of the file is skipped
```

## `E-BAD-DIGIT`

Digit not valid for the literal's base, error.

Example, `tests/fixtures/lex/error_bad_digit.sv`:

```systemverilog
module m;
  localparam logic [3:0] X = 4'b102;
endmodule
```

Reports:

```text
E-BAD-DIGIT 7:35 digit '2' is not valid in a binary literal
```

## `E-BAD-LITERAL-SIZE`

Literal size of zero, or wider than 2^24 - 1 bits, error.

Example, `tests/fixtures/lex/error_zero_width_literal.sv`:

```systemverilog
module m;
  localparam logic X = 0'h1;
endmodule
```

Reports:

```text
E-BAD-LITERAL-SIZE 7:24 size of a sized literal must be greater than zero
```

## `E-UNTERMINATED-STRING`

Newline or end of file inside a string, error.

Example, `tests/fixtures/lex/error_unterminated_string.sv`:

```systemverilog
module m;
  localparam string S = "no closing quote;
endmodule
```

Reports:

```text
E-UNTERMINATED-STRING 7:25 unterminated string literal
```

## `E-UNTERMINATED-COMMENT`

Block comment without */, error.

Example, `tests/fixtures/lex/error_unterminated_comment.sv`:

```systemverilog
module m;
endmodule
/* never closed
```

Reports:

```text
E-UNTERMINATED-COMMENT 8:1 unterminated block comment
```

## `E-UNEXPECTED-CHAR`

Character that cannot start a token, error.

Example, `tests/fixtures/lex/error_unexpected_char.sv`:

```systemverilog
module m (input logic a, output logic y);
  assign y = a § 1'b1;
endmodule
```

Reports:

```text
E-UNEXPECTED-CHAR 7:16 unexpected character '§' (U+00A7)
```

## `E-EXPECTED-TOKEN`

Parser expected a specific token, error.

Example, `tests/fixtures/parse/error_bad_expression.sv`:

```systemverilog
module m (input logic a, b, output logic y, z);
  assign y = a + ;
  assign z = a & b;
endmodule
```

Reports:

```text
E-EXPECTED-TOKEN 7:18 expected expression, found ';'
```

## `E-NESTING-DEPTH`

Nesting deeper than the parser supports, error.

Example, `tests/fixtures/parse/error_nesting_depth.sv`:

```systemverilog
module m (input logic a, output logic y, z);
  assign y = ((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((a))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))));
  assign z = a;
endmodule
```

Reports:

```text
E-NESTING-DEPTH 7:525 expression nested more than 512 levels deep
```

## `W-VERIF-SKIP`

Verification construct skipped, warning.

Example, `tests/fixtures/parse/default_disable.sv`:

```systemverilog
module m (input logic clk, rst_n, output logic q);
  default disable iff (!rst_n);
  assign q = clk;
endmodule
```

Reports:

```text
W-VERIF-SKIP 7:3 skipped default disable
```

## `E-VERIF-SKIP`

Verification construct skipped, in strict mode, error.

Example, `tests/fixtures/parse/verif_skip_strict.sv`:

```systemverilog
class txn;
  rand bit [7:0] data;
endclass

module m;
endmodule
```

Reports:

```text
E-VERIF-SKIP 7:1 class declaration is not allowed in strict mode
```

## `N-NONSYNTH`

Non-synthesizable construct kept but ignored by analysis, note.

Example, `tests/fixtures/parse/cell_library_module.v`:

```systemverilog
`timescale 1ns/1ps
`celldefine
module lib_dff (CLK, D, Q);
  input CLK, D;
  output Q;
  udp_dff i0 (Q, CLK, D);
  specify
    (posedge CLK => (Q +: D)) = (0.1, 0.1);
  endspecify
endmodule
`endcelldefine

primitive udp_dff (q, clk, d);
  output q;
  reg q;
  input clk, d;
  table
    (01) 0 : ? : 0;
    (01) 1 : ? : 1;
    (0?) ? : ? : -;
    ?   (??) : ? : -;
  endtable
endprimitive
```

Reports:

```text
N-NONSYNTH 11:3 specify block is kept but ignored by analysis
```

## `E-UNDECLARED`

Undeclared identifier, error.

Example, `tests/fixtures/elab/error_default_nettype_none.sv`:

```systemverilog
`default_nettype none
module top (input wire a, output wire y);
  assign t = a;
  assign y = t;
endmodule
`default_nettype wire
```

Reports:

```text
E-UNDECLARED 9:10 undeclared identifier 't'
E-UNDECLARED 10:14 undeclared identifier 't'
```

## `E-UNKNOWN-MODULE`

Instance of an undefined module, error.

Example, `tests/fixtures/elab/error_unknown_module.sv`:

```systemverilog
module top (input logic a, output logic y);
  missing_cell u0 (.a(a), .y(y));
endmodule
```

Reports:

```text
E-UNKNOWN-MODULE 8:3 unknown module 'missing_cell'
```

## `E-INSTANCE-NAME`

Instance without a name of something that is not a primitive, error.

Example, `tests/fixtures/elab/error_instance_name.sv`:

```systemverilog
primitive inv (output y, input a);
  table
    0 : 1;
    1 : 0;
  endtable
endprimitive

module child (input logic a, output logic y);
  assign y = !a;
endmodule

module top (input logic a, output logic x, y, z);
  inv (x, a);
  child (.a(a), .y(y));
  child u_child (.a(a), .y(z));
endmodule
```

Reports:

```text
E-INSTANCE-NAME 20:3 instance of 'child' has no name
```

## `E-MODPORT-DIR`

Signal driven against its modport direction, error.

Example, `tests/fixtures/elab/error_modport_direction.sv`:

```systemverilog
interface bus_if;
  logic valid;
  modport dst (input valid);
endinterface

module sink (bus_if.dst b);
  assign b.valid = 1'b0;
endmodule

module top;
  bus_if bus ();
  sink u (.b(bus));
endmodule
```

Reports:

```text
E-MODPORT-DIR 13:10 'valid' is an input of modport 'dst' and cannot be driven
```

## `E-PARAM-LOCAL`

Override of a localparam, error.

Example, `tests/fixtures/elab/error_localparam_override.sv`:

```systemverilog
module leaf #(parameter int W = 4) (output logic [W-1:0] y);
  localparam int D = W * 2;
  assign y = '1;
endmodule

module top (output logic [7:0] y0, output logic [3:0] y1);
  leaf #(.W(8))        u_ok  (.y(y0));
  leaf #(.W(4), .D(3)) u_bad (.y(y1));
endmodule
```

Reports:

```text
E-PARAM-LOCAL 14:17 cannot override localparam 'D' of 'leaf'
```

## `E-PARAM-UNKNOWN`

Override of a parameter that does not exist, error.

Example, `tests/fixtures/elab/error_param_unknown.sv`:

```systemverilog
module leaf #(parameter int W = 4) (output logic [W-1:0] y);
  assign y = '1;
endmodule

module top (output logic [7:0] y0, output logic [5:0] y1);
  leaf #(.W(8))            u_ok  (.y(y0));
  leaf #(.W(6), .DEPTH(2)) u_bad (.y(y1));
endmodule
```

Reports:

```text
E-PARAM-UNKNOWN 13:17 'leaf' has no parameter 'DEPTH'
```

## `E-PORT-UNKNOWN`

Connection to a port that does not exist, error.

Example, `tests/fixtures/elab/error_port_unknown.sv`:

```systemverilog
module leaf (input logic a, output logic y);
  assign y = ~a;
endmodule

module top (input logic a, output logic y0, y1);
  leaf u_ok  (.a(a), .y(y0));
  leaf u_bad (.a(a), .y(y1), .en(1'b1));
endmodule
```

Reports:

```text
E-PORT-UNKNOWN 13:30 port 'en' does not exist in 'leaf'
```

## `E-ENUM-DUP`

Duplicate enum value, error.

Example, `tests/fixtures/elab/error_enum_duplicate_value.sv`:

```systemverilog
module top (output logic [1:0] y, z);
  typedef enum logic [1:0] {RED = 2'd1, GREEN, BLUE = 2'd2} bad_t;
  typedef enum logic [1:0] {OFF, ON} ok_t;
  assign y = BLUE;
  assign z = ON;
endmodule
```

Reports:

```text
E-ENUM-DUP 8:48 enum value of 'BLUE' duplicates 'GREEN'
```

## `E-ENUM-VALUE`

Sized enum value whose size differs from the enum base type, error.

Example, `tests/fixtures/elab/error_enum_value.sv`:

```systemverilog
module top (output logic [2:0] y);
  enum logic [2:0] {G = 4'h2, L = 3'h3, M = 5} e;
  assign y = e;
endmodule
```

Reports:

```text
E-ENUM-VALUE 8:25 value of enum constant 'G' is 4 bits wide, its base type 3
```

## `E-ENUM-ASSIGN`

Value that is not of the enum type assigned to an enum variable, error.

Example, `tests/fixtures/elab/error_enum_assign.sv`:

```systemverilog
module top (input logic [1:0] d, output logic [1:0] y);
  typedef enum logic [1:0] {A, B, C} abc_t;
  typedef enum logic [1:0] {X, Y, Z} xyz_t;
  abc_t s, t, u, v, w;
  always_comb begin
    s = 1;
    t = A + 1;
    u = X;
    v = B;
    v += 1;
    w = C;
    w++;
  end
  assign y = s ^ t ^ u ^ v ^ w;
endmodule
```

Reports:

```text
E-ENUM-ASSIGN 12:5 value assigned to a variable of type 'top.abc_t' is not of that type
E-ENUM-ASSIGN 13:5 value assigned to a variable of type 'top.abc_t' is not of that type
E-ENUM-ASSIGN 14:5 value assigned to a variable of type 'top.abc_t' is not of that type
E-ENUM-ASSIGN 16:5 value assigned to a variable of type 'top.abc_t' is not of that type
E-ENUM-ASSIGN 18:5 value assigned to a variable of type 'top.abc_t' is not of that type
```

## `E-UNKNOWN-TYPE`

Type name that nothing declares, or a forward typedef that is never completed, error.

Example, `tests/fixtures/elab/error_unknown_type.sv`:

```systemverilog
module top (input logic [3:0] a, output logic [3:0] y);
  typedef missing_t alias_t;
  typedef never_t;
  typedef later_t;
  typedef logic [3:0] later_t;
  other_t v;
  later_t w;
  assign w = a;
  assign y = w;
endmodule
```

Reports:

```text
E-UNKNOWN-TYPE 8:11 unknown type 'missing_t'
E-UNKNOWN-TYPE 9:3 forward typedef 'never_t' is never completed
E-UNKNOWN-TYPE 12:3 unknown type 'other_t'
```

## `E-SPECPARAM`

Specparam used in the value of a parameter, error.

Example, `tests/fixtures/elab/error_specparam.sv`:

```systemverilog
module top (input logic a, output logic y);
  specparam delay = 50;
  specparam twice = 2 * delay;
  parameter p = delay + 2;
  localparam q = 1 + twice;
  localparam r = 3;
  parameter s = r + 1;
  assign y = a;
endmodule
```

Reports:

```text
E-SPECPARAM 10:17 specparam 'delay' is used in a parameter
E-SPECPARAM 11:22 specparam 'twice' is used in a parameter
```

## `E-PACKED-INIT`

Default value on a member of a packed structure, error.

Example, `tests/fixtures/elab/error_packed_init.sv`:

```systemverilog
module top (input logic [3:0] a, output logic [7:0] y);
  typedef struct packed {
    logic [3:0] hi = 4'h5;
    logic [3:0] lo;
  } bad_t;
  typedef struct {
    logic [3:0] hi = 4'h5;
    logic [3:0] lo;
  } good_t;
  bad_t b;
  good_t g;
  assign b = {a, a};
  assign y = b;
endmodule
```

Reports:

```text
E-PACKED-INIT 9:22 member 'hi' of a packed structure has a default value
```

## `E-SELECT-WIDTH`

Indexed part-select whose width is not positive, error.

Example, `tests/fixtures/elab/error_select_width.sv`:

```systemverilog
module top #(parameter int Z = 0) (input logic [7:0] a, output logic [7:0] y);
  localparam int N = -2;
  logic [7:0] t;
  assign t[4+:Z] = a[1+:Z];
  assign t[3:0] = a[7-:N];
  assign y = {a[4+:4], t[3-:4]};
endmodule
```

Reports:

```text
E-SELECT-WIDTH 10:15 width of an indexed part-select is 0, it must be positive
E-SELECT-WIDTH 10:25 width of an indexed part-select is 0, it must be positive
E-SELECT-WIDTH 11:24 width of an indexed part-select is -2, it must be positive
```

## `E-STREAM-WIDTH`

Stream wider than the value it is assigned to, error.

Example, `tests/fixtures/elab/error_stream_width.sv`:

```systemverilog
module top (input logic [7:0] a, input logic [7:0] b, output logic [15:0] y, output logic [7:0] z);
  logic [7:0] init = {<<{a, b}};
  logic [7:0] narrow;
  assign z = {<<4{a, b}};
  always_comb narrow = {>>{a, b}};
  assign y = {<<8{a, b}};
endmodule
```

Reports:

```text
E-STREAM-WIDTH 8:15 stream of 16 bits does not fit the 8-bit value it is assigned to
E-STREAM-WIDTH 10:10 stream of 16 bits does not fit the 8-bit value it is assigned to
E-STREAM-WIDTH 11:15 stream of 16 bits does not fit the 8-bit value it is assigned to
```

## `E-PATTERN-COUNT`

Positional assignment pattern with the wrong number of values, error.

Example, `tests/fixtures/elab/error_pattern_count.sv`:

```systemverilog
module top (input logic [7:0] a, output logic [7:0] y);
  typedef struct {
    logic [7:0] lo;
    logic [7:0] hi;
  } pair_t;
  pair_t two[1:0] = '{0, 0, 1, 1};
  pair_t one = '{a, a, a};
  logic [7:0] m[3:0] = '{a, a, a};
  pair_t ok1 = '{a, 8'd1};
  logic [7:0] ok2[3:0] = '{4{a}};
  logic [7:0] ok3[3:0] = '{default: a};
  pair_t ok4[1:0] = '{'{a, a}, '{a, a}};
  assign y = ok1.lo ^ ok2[0] ^ ok3[1] ^ ok4[0].hi;
endmodule
```

Reports:

```text
E-PATTERN-COUNT 12:10 assignment pattern has 4 values for 2 elements
E-PATTERN-COUNT 13:10 assignment pattern has 3 values for 2 members
E-PATTERN-COUNT 14:15 assignment pattern has 3 values for 4 elements
```

## `E-REDECLARED`

Name declared twice in one scope, error.

Example, `tests/fixtures/elab/error_redeclared.sv`:

```systemverilog
module top (input logic a, output logic y);
  logic v;
  wire v;
  logic a;
  assign v = a;
  assign y = v;
endmodule
```

Reports:

```text
E-REDECLARED 9:8 'v' is already declared in this scope
E-REDECLARED 10:9 'a' is already declared in this scope
```

## `E-VAR-DRIVERS`

Variable with a continuous driver and another driver, error.

Example, `tests/fixtures/elab/error_var_drivers.sv`:

```systemverilog
module src (output logic [3:0] o);
  assign o = 4'd1;
endmodule

module top (input logic clk, input logic [3:0] d, output logic [3:0] m, n, p, s);
  assign m = d;
  always_ff @(posedge clk) m <= ~d;
  assign n = d;
  assign n = ~d;
  src u (.o(p));
  always_comb p = d;
  assign s[1:0] = d[1:0];
  always_comb s[3:2] = d[3:2];
endmodule
```

Reports:

```text
E-VAR-DRIVERS 12:10 variable 'm' has a continuous driver and another driver
E-VAR-DRIVERS 14:10 variable 'n' has a continuous driver and another driver
E-VAR-DRIVERS 16:10 variable 'p' has a continuous driver and another driver
```

## `E-PROC-NET`

Procedural assignment to a net, error.

Example, `tests/fixtures/elab/error_proc_net.sv`:

```systemverilog
module top (input logic a, output wire w, output logic v);
  wire [3:0] c;
  initial w = 1'b0;
  always @* begin
    v = a;
    c[0] = a;
  end
  initial c++;
endmodule
```

Reports:

```text
E-PROC-NET 9:11 net 'w' is assigned in procedural code
E-PROC-NET 12:5 net 'c' is assigned in procedural code
E-PROC-NET 14:11 net 'c' is assigned in procedural code
```

## `E-VOID-RETURN`

Return with a value from a void function, error.

Example, `tests/fixtures/elab/error_void_return.sv`:

```systemverilog
module top (input int a, output int y);
  function void show(int x);
    if (x < 0) return;
    return x;
  endfunction
  function int twice(int x);
    return 2 * x;
  endfunction
  assign y = twice(a);
endmodule
```

Reports:

```text
E-VOID-RETURN 10:5 void function 'show' returns a value
```

## `E-WIDTH-LIMIT`

Dimension or packed type wider than 2^24 - 1 bits, error.

Example, `tests/fixtures/elab/error_width_limit.sv`:

```systemverilog
module top (output logic y);
  logic [(1 << 24) - 1:0] wide;
  logic [4095:0][4095:0] square;
  typedef struct packed { logic [(1 << 23) - 1:0] a, b, c; } wide_t;
  wide_t record;
  logic [7:0] fine;
  assign wide = '1;
  assign y = fine[0];
endmodule
```

Reports:

```text
E-WIDTH-LIMIT 8:9 dimension [16777215:0] has 16777216 elements, more than 16777215
E-WIDTH-LIMIT 9:3 packed type is wider than 16777215 bits
E-WIDTH-LIMIT 10:11 packed type is wider than 16777215 bits
```

## `E-ELAB-LIMIT`

Instance array, generate loop, design or constant function over the supported size, error.

Example, `tests/fixtures/elab/error_const_function_nested_steps.sv`:

```systemverilog
module top (output logic [7:0] y);
  function automatic int spin(input int n);
    while (n > 0) n++;
    return n;
  endfunction

  function automatic int many(input int k);
    int s = 0;
    for (int i = 0; i < k; i++) s += spin(i + 1);
    return s;
  endfunction

  localparam int A = many(1000);
  assign y = 8'(A);
endmodule
```

Reports:

```text
E-ELAB-LIMIT 19:22 constant function 'many' does not finish within 100000 steps
```

## `E-GENVAR-REPEAT`

Generate loop whose genvar has the same value twice, error.

Example, `tests/fixtures/elab/error_genvar_repeat.sv`:

```systemverilog
module top (output logic y);
  for (genvar i = 0; i < 8; i = i * 2) begin : stuck
    wire w;
  end
  for (genvar i = 0; i < 4; i = (i + 1) % 3) begin : around
    wire w;
  end
  assign y = 1'b0;
endmodule
```

Reports:

```text
E-GENVAR-REPEAT 8:3 genvar 'i' has the value 0 more than once
E-GENVAR-REPEAT 11:3 genvar 'i' has the value 0 more than once
```

## `E-RECURSIVE-INST`

Unbounded recursive instantiation, error.

Example, `tests/fixtures/elab/error_recursive_instantiation.sv`:

```systemverilog
module tree #(parameter int D = 2) (input logic a, output logic y);
  if (D > 0) begin : g
    tree #(.D(D - 1)) u (.a(a), .y(y));
  end else begin : g_leaf
    assign y = ~a;
  end
endmodule

module self_inst (input logic a, output logic y);
  self_inst u (.a(a), .y(y));
endmodule

module top (input logic a, output logic y0, y1);
  tree #(.D(3)) u_ok  (.a(a), .y(y0));
  self_inst     u_bad (.a(a), .y(y1));
endmodule
```

Reports:

```text
E-RECURSIVE-INST 16:13 instantiation of 'self_inst' recurses without end
```

## `E-NOT-EXPANDED`

Dataflow of a design whose instances are not expanded, error.

Example, `tests/fixtures/dataflow/error_not_expanded.sv`:

```systemverilog
module inv (input logic a, output logic y);
  assign y = ~a;
endmodule

module top (input logic a, output logic y);
  inv u (.a(a), .y(y));
endmodule
```

Reports:

```text
E-NOT-EXPANDED 12:1 dataflow needs a design with expanded instances
```

## `W-DEFPARAM`

defparam used, warning.

Example, `tests/fixtures/elab/defparam_override.v`:

```systemverilog
module leaf #(parameter W = 4) (output [W-1:0] y);
  assign y = {W{1'b1}};
endmodule

module top (output [7:0] y0, output [3:0] y1);
  leaf u0 (.y(y0));
  leaf u1 (.y(y1));
  defparam u0.W = 8;
endmodule
```

Reports:

```text
W-DEFPARAM 14:12 defparam of 'u0.W' is deprecated; override the parameter in the instantiation
```

## `W-WIDTH-TRUNC`

Assignment truncates the value, warning.

Example, `tests/fixtures/elab/width_truncation.sv`:

```systemverilog
module top (input logic [15:0] a, output logic [7:0] y);
  assign y = a;
endmodule
```

Reports:

```text
W-WIDTH-TRUNC 8:10 assignment truncates 16-bit value to 8 bits
```

## `W-LITERAL-TRUNC`

Literal value does not fit its size, warning.

Example, `tests/fixtures/elab/literal_truncation.sv`:

```systemverilog
module top (output logic [7:0] y, z);
  localparam logic [7:0] P = 8'd300;
  localparam logic [7:0] Q = 8'd255;
  assign y = P;
  assign z = Q;
endmodule
```

Reports:

```text
W-LITERAL-TRUNC 8:30 literal 8'd300 does not fit in 8 bits
```

## `W-PORT-WIDTH`

Port connected with a different width, warning.

Example, `tests/fixtures/elab/port_width_mismatch.sv`:

```systemverilog
module leaf (input logic [7:0] a, output logic [7:0] y);
  assign y = ~a;
endmodule

module top (input logic [3:0] a, output logic [3:0] y, output logic [7:0] y_ok);
  leaf u_bad (.a(a), .y(y));
  leaf u_ok  (.a({4'h0, a}), .y(y_ok));
endmodule
```

Reports:

```text
W-PORT-WIDTH 12:15 port 'a' of 'u_bad' is 8 bits wide but is connected to 4 bits
W-PORT-WIDTH 12:22 port 'y' of 'u_bad' is 8 bits wide but is connected to 4 bits
```

## `N-IMPLICIT-NET`

Implicit net created, note.

Example, `tests/fixtures/elab/implicit_net.v`:

```systemverilog
module leaf (input a, output y);
  assign y = a;
endmodule

module top (input a, output y);
  leaf u0 (.a(a),   .y(mid));
  leaf u1 (.a(mid), .y(y));
endmodule
```

Reports:

```text
N-IMPLICIT-NET 11:24 implicit net 'mid' declared
```

## `N-BLACKBOX`

Undefined module treated as a black-box cell, note.

Example, `tests/fixtures/elab/netlist_blackbox.v`:

```systemverilog
module top (clk, a, b, y);
  input clk;
  input a;
  input b;
  output y;
  wire _0_;
  wire _1_;
  sky130_fd_sc_hd__nand2_1 _2_ (.A(a), .B(b), .Y(_0_));
  sky130_fd_sc_hd__inv_1   _3_ (.A(_0_), .Y(_1_));
  sky130_fd_sc_hd__dfxtp_1 _4_ (.CLK(clk), .D(_1_), .Q(y));
endmodule
```

Reports:

```text
N-BLACKBOX 14:28 undefined module 'sky130_fd_sc_hd__nand2_1' is treated as a black box
N-BLACKBOX 15:28 undefined module 'sky130_fd_sc_hd__inv_1' is treated as a black box
N-BLACKBOX 16:28 undefined module 'sky130_fd_sc_hd__dfxtp_1' is treated as a black box
```

## `N-UNCONNECTED`

Input port left unconnected, note.

Example, `tests/fixtures/elab/unconnected_input.sv`:

```systemverilog
module leaf (input logic a, input logic en, output logic y);
  assign y = a & en;
endmodule

module top (input logic a, output logic y0, y1);
  leaf u_empty   (.a(a), .en(), .y(y0));
  leaf u_missing (.a(a), .y(y1));
endmodule
```

Reports:

```text
N-UNCONNECTED 11:8 input 'en' of 'u_empty' is unconnected
N-UNCONNECTED 12:8 input 'en' of 'u_missing' is unconnected
```

## `W-MULTI-DRIVER`

Same bits driven by more than one driver, warning.

Example, `tests/fixtures/dataflow/force_release.sv`:

```systemverilog
module cell_ff (input logic clk, d, output logic q);
  always_ff @(posedge clk) q <= d;
endmodule

module top (input logic clk, d, test, output logic q, r);
  cell_ff u_ff (.*);
  always @(test)
    if (test) force u_ff.q = 1'b0;
    else release u_ff.q;
  always @(test, d)
    if (test) assign r = d;
    else deassign r;
endmodule
```

Reports:

```text
W-MULTI-DRIVER 10:3 'top.u_ff.q' has more than one driver
```

## `W-LATCH-INFERRED`

Latch inferred from incomplete assignment, warning.

Example, `tests/fixtures/dataflow/force_release.sv`:

```systemverilog
module cell_ff (input logic clk, d, output logic q);
  always_ff @(posedge clk) q <= d;
endmodule

module top (input logic clk, d, test, output logic q, r);
  cell_ff u_ff (.*);
  always @(test)
    if (test) force u_ff.q = 1'b0;
    else release u_ff.q;
  always @(test, d)
    if (test) assign r = d;
    else deassign r;
endmodule
```

Reports:

```text
W-LATCH-INFERRED 15:3 latch inferred for 'top.u_ff.q'
W-LATCH-INFERRED 18:3 latch inferred for 'top.r'
```

## `W-COMB-LOOP`

Combinational loop, warning.

Example, `tests/fixtures/dataflow/combinational_loop.sv`:

```systemverilog
module top (input logic a, output logic y);
  logic loop_p, loop_q;
  assign loop_p = a & loop_q;
  assign loop_q = ~loop_p;
  assign y = loop_q;
endmodule
```

Reports:

```text
W-COMB-LOOP 9:10 combinational loop through 'top.loop_p', 'top.loop_q'
```

## `W-CASE-COVERED`

Case item that is never chosen, as an earlier one covers it, warning.

Example, `tests/fixtures/dataflow/case_item_covered.sv`:

```systemverilog
module top (input logic [1:0] s, input logic a, b, c, output logic w, x, y, z);
  localparam logic [1:0] LAST = 2'd2;
  always_comb
    case (s)
      2'b00: w = a;
      2'b01, 2'b00: w = b;
      LAST: w = c;
      2'b10: w = 1'b1;
      default: w = 1'b0;
    endcase
  always_comb
    casez (s)
      2'b1?: x = a;
      2'b10: x = b;
      2'b?1: x = c;
      default: x = 1'b0;
    endcase
  always_comb
    casex (s)
      2'bx0: y = a;
      2'b1z: y = b;
      default: y = c;
    endcase
  always_comb
    case (s) inside
      2'b?1: z = a;
      2'b11: z = b;
      default: z = c;
    endcase
endmodule
```

Reports:

```text
W-CASE-COVERED 12:14 an earlier case item covers '2'b0'
W-CASE-COVERED 14:7 an earlier case item covers '2'b10'
W-CASE-COVERED 20:7 an earlier case item covers '2'b10'
W-CASE-COVERED 33:7 an earlier case item covers '2'b11'
```

## `W-SENSITIVITY`

Sensitivity list without a signal that the block reads, warning.

Example, `tests/fixtures/dataflow/sensitivity_incomplete.sv`:

```systemverilog
module top (
  input logic a, b, en, input logic [3:0] v, input logic [1:0] i,
  output logic x, y, z, w, q, m
);
  logic [3:0] mem [0:3];
  logic limit = 1'b1;
  always @(a) x = a & b;
  always @(v[3:2]) y = ^v;
  always @(a, b, en) if (en) z = a & limit; else z = b;
  always @(a or v) begin
    w = a;
    w = w ^ v[0];
  end
  always @(en) if (en) q = a;
  always @(v) mem[v[1:0]] = v;
  always @(i) m = mem[i][0];
endmodule
```

Reports:

```text
W-SENSITIVITY 14:3 sensitivity list lacks 'b'
W-SENSITIVITY 15:3 sensitivity list lacks 'v[1:0]'
W-SENSITIVITY 21:3 sensitivity list lacks 'a'
W-SENSITIVITY 23:3 sensitivity list lacks 'mem'
```

## `W-RACE`

Blocking assignment that another block reads on the same clock edge, warning.

Example, `tests/fixtures/dataflow/blocking_race.sv`:

```systemverilog
module top (input logic clk, input logic [3:0] d, output logic [3:0] q, r, s, t, u);
  logic [3:0] a, b, c, own, mem [2];
  integer i;
  always @(posedge clk) begin
    a = d;
    b <= d;
    c = d;
    own = d;
    s <= own;
    mem[d[0]] = d;
    for (i = 0; i < 4; i = i + 1) t[i] <= d[3 - i];
  end
  always @(posedge clk) begin
    q <= a & b;
    if (mem[0][0]) u <= d;
    for (i = 0; i < 4; i = i + 1) r[i] <= d[i];
  end
  logic [3:0] late;
  always @(negedge clk) late <= c;
endmodule
```

Reports:

```text
W-RACE 11:5 another block reads 'a' on the clock edge that assigns it with '='
W-RACE 16:5 another block reads 'mem' on the clock edge that assigns it with '='
```

## `W-LOOP-UNROLL`

Loop whose iterations are not known, warning.

Example, `tests/fixtures/dataflow/loop_not_unrolled.sv`:

```systemverilog
module top (input logic [3:0] a, b, n, output logic [3:0] ones, r, s, t);
  always_comb begin
    logic [3:0] left;
    ones = '0;
    left = a;
    while (left != 0) begin
      ones = ones + left[0];
      left = left >> 1;
    end
  end
  always_comb begin
    r = b;
    repeat (n) r = r ^ a;
  end
  always_comb begin
    s = '0;
    for (int i = 0; i < 4; i++)
      if (a[i]) i = 4;
      else s[i] = b[i];
  end
  always_comb begin
    logic [3:0] queue[$];
    t = a;
    foreach (queue[i]) t = t + queue[i];
  end
endmodule
```

Reports:

```text
W-LOOP-UNROLL 12:5 loop cannot be unrolled, the values it assigns are unknown
W-LOOP-UNROLL 19:5 loop cannot be unrolled, the values it assigns are unknown
W-LOOP-UNROLL 23:5 loop cannot be unrolled, the values it assigns are unknown
W-LOOP-UNROLL 30:5 loop cannot be unrolled, the values it assigns are unknown
```

## `W-UNFOLLOWED`

Construct whose effect the dataflow does not have, or has only in part, warning.

Example, `tests/fixtures/dataflow/call_not_followed.sv`:

```systemverilog
module top (input logic [3:0] a, output logic [7:0] y);
  task automatic count(input logic [3:0] n, inout logic [7:0] acc);
    if (n != 0) begin
      acc = acc + 1;
      count(n - 1, acc);
    end
  endtask
  always_comb begin
    y = 0;
    count(a, y);
  end
endmodule
```

Reports:

```text
W-UNFOLLOWED 11:13 call of 'count' is not followed, what it assigns has no driver
```

## `W-READMEM`

Memory contents file that cannot be read, or text in it that is not an address or a word, warning.

Example, `tests/fixtures/elab/readmem_missing_file.sv`:

```systemverilog
module top (input logic [1:0] ad, output logic [7:0] q);
  logic [7:0] m [4];
  initial $readmemh("data/no_such_file.hex", m);
  assign q = m[ad];
endmodule
```

Reports:

```text
W-READMEM 9:11 cannot read memory file 'data/no_such_file.hex'
```

## `W-UNDRIVEN`

Signal, or bits of one, read but never driven, warning.

Example, `tests/fixtures/dataflow/undriven_bits.sv`:

```systemverilog
module top (input logic [3:0] a, input logic i, output logic x, y, z, w);
  logic [7:0] part, set;
  logic [1:0][3:0] lanes;
  struct packed { logic valid; logic [2:0] tag; } entry;
  assign part[3:0] = a;
  assign lanes[0] = a;
  assign entry.tag = a[2:0];
  initial set[7:4] = 4'd9;
  assign set[3:0] = a;
  assign x = part[2] & part[5];
  assign y = lanes[i][0];
  assign z = entry.valid;
  assign w = ^set;
endmodule
```

Reports:

```text
W-UNDRIVEN 8:15 'top.part[5]' is read but never driven
W-UNDRIVEN 9:20 'top.lanes[1]' is read but never driven
W-UNDRIVEN 10:51 'top.entry.valid' is read but never driven
```

## `N-UNUSED`

Signal driven but never read, note.

Example, `tests/fixtures/dataflow/unused_signal.sv`:

```systemverilog
module top (input logic a, b, output logic y);
  logic never_read;
  assign never_read = a | b;
  assign y = a & b;
endmodule
```

Reports:

```text
N-UNUSED 7:9 'top.never_read' is driven but never read
```

## `E-EMIT-UNSUPPORTED`

Construct the elaborated Verilog output cannot represent, error.

Example, `tests/fixtures/codegen/emit_error_copy_type.sv`:

```systemverilog
interface holder #(parameter type T = logic);
  T value;
endinterface

module top (input logic go, input logic [1:0] d, output logic [1:0] n, m, p);
  typedef enum logic [1:0] {IDLE, RUN, DONE} state_t;
  state_t state, chosen;
  holder #(.T(state_t)) h ();
  struct { logic [1:0] v; } x, y;
  struct packed { logic [1:0] v; } a, b;
  assign h.value = go ? RUN : IDLE;
  assign state = h.value;
  always_comb chosen = go ? h.value : DONE;
  assign x.v = d;
  assign y = x;
  assign a.v = d;
  assign b = a;
  assign n = state ^ chosen;
  assign m = y.v;
  assign p = b.v;
endmodule
```

Reports:

```text
E-EMIT-UNSUPPORTED 18:18 'value' has the type of an enum that 'holder' does not declare
E-EMIT-UNSUPPORTED 19:29 'value' has the type of an enum that 'holder' does not declare
E-EMIT-UNSUPPORTED 21:14 'y' and 'x' have an unpacked structure type without a name
```

## `E-RTLIL-UNSUPPORTED`

Construct the RTLIL output cannot represent, error.

Example, `tests/fixtures/codegen/rtlil_error_call.sv`:

```systemverilog
module top (input logic en, input logic [3:0] a, output logic y, output logic [3:0] z);
  function automatic logic carry(input logic [3:0] x, output logic [3:0] o);
    {carry, o} = x + 4'd3;
  endfunction
  always_comb begin
    z = a;
    y = en && carry(a, z);
  end
endmodule
```

Reports:

```text
E-RTLIL-UNSUPPORTED 13:15 this expression has no rtlil form
E-RTLIL-UNSUPPORTED 13:15 this expression has no rtlil form
```
