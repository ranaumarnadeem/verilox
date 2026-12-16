// @test: elab
// @desc: without expansion leaf appears once for each width and the instances of leaf and pair refer to modules
// @lrm: VLX-ELAB
// @top: top
// @unexpanded
module leaf #(parameter int W = 4) (input logic [W-1:0] a, output logic [W-1:0] y);
  logic [W-1:0] n;
  assign n = ~a;
  assign y = n;
endmodule

module pair (input logic [3:0] a, output logic [3:0] y [2]);
  for (genvar i = 0; i < 2; i++) begin : g
    leaf u (.a(a), .y(y[i]));
  end
endmodule

module top (input logic [7:0] a, output logic [7:0] y, output logic [3:0] w0 [2], w1 [2]);
  leaf #(.W(8)) u (.a(a), .y(y));
  pair p0 (.a(a[3:0]), .y(w0));
  pair p1 (.a(a[7:4]), .y(w1));
endmodule
