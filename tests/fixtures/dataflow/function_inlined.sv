// @test: dataflow
// @desc: y is driven through function max8; its fan-in is a and b, the function arguments are not signals
// @lrm: VLX-DATAFLOW, 13.4
// @top: top
module top (input logic [7:0] a, b, output logic [7:0] y);
  function automatic logic [7:0] max8(input logic [7:0] lhs, rhs);
    return (lhs > rhs) ? lhs : rhs;
  endfunction

  assign y = max8(a, b);
endmodule
