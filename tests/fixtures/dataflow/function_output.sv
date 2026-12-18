// @test: dataflow
// @desc: output arguments of functions are driven, for void functions and for calls in expressions, conditions and declarations
// @lrm: VLX-DATAFLOW, 13.4.1, 13.5
// @top: top
module top (
    input  logic [3:0] a,
    input  logic [3:0] b,
    output logic [3:0] inverted,
    output logic [4:0] total,
    output logic [3:0] chosen,
    output logic [3:0] side
);
  function automatic void invert(input logic [3:0] x, output logic [3:0] o);
    o = ~x;
  endfunction
  function automatic logic split(input logic [3:0] x, output logic [2:0] low);
    low = x[2:0];
    return x[3];
  endfunction
  function automatic logic [3:0] note(input logic [3:0] x);
    side = x;
    return x;
  endfunction
  always_comb begin
    logic [2:0] p, q;
    automatic logic top_bit = split(a, p);
    invert(a, inverted);
    total = split(b, q) + top_bit;
    total = total + p + q;
    if (split(a ^ b, p)) chosen = {1'b0, p};
    else chosen = b;
    void'(note(a & b));
  end
endmodule
