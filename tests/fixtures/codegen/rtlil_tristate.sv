// @test: codegen
// @desc: continuous drivers that are z under a condition become $tribuf cells sharing the net
// @lrm: VLX-RTLIL, 6.6.1, 28.3
// @top: top
module top (input logic [1:0] sel, input logic a, b, en,
            input logic [3:0] d, e, output wire [3:0] y, output wire [1:0] n, output wire t);
  assign y = (sel == 0) ? d : 4'bz;
  assign y = (sel == 1) ? e : 4'bz;
  assign y = (sel == 2) ? 4'bz : ~d;
  assign n = a ? d[1:0] : (b ? ~d[1:0] : 2'bz);
  bufif1 g (t, d[3], en);
endmodule
