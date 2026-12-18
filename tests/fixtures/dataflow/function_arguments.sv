// @test: dataflow
// @desc: arguments by name go to the argument of that name, one left out has its default, and a direction without a type starts a new one
// @lrm: VLX-DATAFLOW, 13.3, 13.5.3, 13.5.4
// @top: top
module top (
    input  logic [7:0] a,
    input  logic [7:0] b,
    output logic [7:0] named,
    output logic [7:0] left_out,
    output logic [7:0] one_bit
);
  localparam logic [7:0] Step = 8'd3;
  function automatic logic [7:0] sub(input logic [7:0] x, input logic [7:0] y = Step);
    return x - y;
  endfunction
  function automatic logic [7:0] add(input logic [7:0] x, input carry);
    return x + carry;
  endfunction
  assign named = sub(.y(a), .x(b));
  assign left_out = sub(a);
  assign one_bit = add(a, b);
endmodule
