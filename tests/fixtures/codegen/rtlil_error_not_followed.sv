// @test: codegen
// @desc: rtlil reports what the design does not follow: iff in a list of events, force, a wait in an always block, a pull on a driven net, tran, alias and a toggling primitive
// @lrm: VLX-RTLIL, 9.4.2.3, 9.4.3, 10.6.2, 10.11, 28.8, 28.10, 29.6
// @top: top
// @expect: error
// @diag: E-RTLIL-UNSUPPORTED
// @diag: W-UNFOLLOWED
primitive udp_toggle (output reg q, input clk);
  table
    r : 0 : 1;
    r : 1 : 0;
    f : ? : -;
  endtable
endprimitive

module child (input logic d, output logic q);
  assign q = d;
endmodule

module top (
  input logic clk, rst, d, inout wire pad, near, output wire alias_y, t,
  output logic listed, waited, q
);
  always_ff @(posedge clk iff !rst or posedge rst) listed <= rst ? 1'b0 : d;
  always_ff @(posedge clk) wait (d) waited <= d;
  child u_child (.d, .q);
  always @(posedge rst) force u_child.q = 1'b0;
  pullup (pad);
  tran (near, pad);
  alias alias_y = near;
  udp_toggle u_toggle (t, clk);
endmodule
