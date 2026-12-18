// @test: codegen
// @desc: tasks and functions with outputs become part of the process; a function sees what the process assigned before the call
// @lrm: VLX-RTLIL, 13.3, 13.4, 13.5
// @top: top
module top (
    input  logic       clk,
    input  logic [3:0] a,
    input  logic [3:0] b,
    output logic [3:0] y,
    output logic [3:0] z,
    output logic [3:0] r
);
  logic [3:0] m;
  function automatic logic [3:0] mixed(input logic [3:0] x);
    return x ^ m;
  endfunction
  function automatic logic carry(input logic [3:0] x, output logic [3:0] o);
    {carry, o} = x + m;
  endfunction
  task load;
    r <= a;
  endtask
  always_comb begin
    m = a;
    y = mixed(b);
    m = b;
    y = y + mixed(b);
    if (carry(a, z)) z = '1;
  end
  always_ff @(posedge clk) if (b[0]) load;
endmodule
