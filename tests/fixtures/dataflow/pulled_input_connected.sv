// @test: dataflow
// @desc: the pull of an input is not followed when it is connected, in a top module or behind a port expression
// @lrm: VLX-DATAFLOW, 6.6.5, 23.2.2.1
// @top: top
// @expect: warning
// @diag: W-UNFOLLOWED
module leaf (input tri1 a, input tri0 b, output y);
  assign y = a & b;
endmodule
module part (.p({a, b}), y);
  input tri1 a;
  input b;
  output y;
  assign y = a ^ b;
endmodule
module top (input tri0 i, output y, z);
  leaf u (.a(i), .b(1'b1), .y(y));
  part v (.p({i, i}), .y(z));
endmodule
