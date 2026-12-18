// @test: dataflow
// @desc: a task drives its output arguments and the signals it assigns by name, in comb and clocked processes
// @lrm: VLX-DATAFLOW, 13.3, 13.5
// @top: top
module top (
    input  logic       clk,
    input  logic       rst,
    input  logic [7:0] a,
    input  logic [7:0] b,
    output logic [7:0] sum,
    output logic [7:0] both,
    output logic [7:0] twice,
    output logic [7:0] r
);
  task automatic add(input logic [7:0] x, y, output logic [7:0] o);
    logic [7:0] a;
    a = x;
    o = a + y;
  endtask
  task mix;
    both = a ^ b;
  endtask
  task automatic double(inout logic [7:0] v);
    add(v, v, v);
  endtask
  task load(input logic [7:0] x);
    r <= x;
  endtask
  always_comb begin
    add(a, b, sum);
    mix;
    twice = b;
    double(twice);
  end
  always_ff @(posedge clk) if (rst) load('0); else load(.x(a));
endmodule
