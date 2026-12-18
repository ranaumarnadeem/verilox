// @test: dataflow
// @desc: a function depends on the signals it reads by name, at the value they have when it is called
// @lrm: VLX-DATAFLOW, 13.4
// @top: top
module top (
    input  logic       clk,
    input  logic       en,
    input  logic [7:0] a,
    input  logic [7:0] b,
    output logic [7:0] y,
    output logic [7:0] z,
    output logic [7:0] count
);
  logic [7:0] m;
  function automatic logic [7:0] inner(input logic [7:0] x);
    return x ^ m;
  endfunction
  function automatic logic [7:0] outer(input logic [7:0] x);
    return inner(x) + 8'd1;
  endfunction
  function automatic logic [7:0] next(input logic step);
    return step ? count + 8'd1 : count;
  endfunction
  always_comb begin
    m = a;
    y = outer(b);
    m = b;
    z = outer(8'd2);
  end
  always_ff @(posedge clk) count <= next(en);
endmodule
