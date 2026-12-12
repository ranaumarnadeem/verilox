// @test: parse
// @desc: specify block with path delays is kept with a note
// @lrm: 30, VLX-NONSYNTH
// @diag: N-NONSYNTH
module buf_cell (a, y);
  input a;
  output y;
  buf (y, a);
  specify
    specparam tpd = 1.2;
    (a => y) = (tpd, tpd);
  endspecify
endmodule
