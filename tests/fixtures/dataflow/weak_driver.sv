// @test: dataflow
// @desc: a driver weaker than strong counts while the other drivers of its net are z, and one that is strong with one of its values is reported
// @expect: warning
// @lrm: VLX-DATAFLOW, 28.3, 10.3
// @diag: W-UNFOLLOWED
// @top: top
module top (input logic en, d, a, b, output logic y, z, v, w);
  wire n, m, p;
  assign (weak0, weak1) n = 1'b1;
  assign n = en ? d : 1'bz;
  assign (pull0, pull1) m = a;
  wire (weak1, strong0) k = a;
  assign k = en ? d : 1'bz;
  buf (pull0, weak1) g (p, a);
  assign (strong0, strong1) p = en ? b : 1'bz;
  assign y = n, z = m, v = k, w = p;
endmodule
