// @test: preprocess
// @desc: commas inside (), {}, [] and strings do not split macro arguments
// @lrm: 22.5.1
`define ONE(x) x
module m (input logic [3:0] a, b, output logic [7:0] y, z);
  assign y = `ONE({a, b});
  assign z = `ONE(f(a, b));
  localparam string S = `ONE("a, b");
  function automatic logic [7:0] f(logic [3:0] p, q);
    return {p, q};
  endfunction
endmodule
