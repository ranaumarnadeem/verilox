// @test: parse
// @desc: generate region containing nested named loops
// @lrm: 27.3, 27.4
module m #(parameter int R = 2, C = 3) ();
  generate
    for (genvar r = 0; r < R; r++) begin : row
      for (genvar c = 0; c < C; c++) begin : col
        logic bit_q;
      end
    end
  endgenerate
endmodule
