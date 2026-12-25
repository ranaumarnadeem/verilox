// @test: dataflow
// @desc: tran gates and alias connect both ways and are followed one way, a trireg net keeps a charge that is not followed; W-UNFOLLOWED
// @lrm: VLX-DATAFLOW, 28.8, 10.11, 6.6.4
// @top: top
// @expect: warning
// @diag: W-UNFOLLOWED
module top (input a, en, output y, z, output [1:0] joined, output held);
  wire t, c;
  assign t = a;
  tran (y, t);
  tranif1 (z, t, en);
  wire [1:0] n = {a, en};
  alias joined = n;
  trireg charge;
  nmos (charge, a, en);
  assign held = charge;
endmodule
