// @test: elab
// @desc: each loop iteration has its own interface instance g[i].lane, bound to the inv4 instance g[i].u
// @lrm: 25.3, 27.4
// @top: top
interface lane_if;
  logic [3:0] d;
endinterface

module inv4 (lane_if l, output logic [3:0] q);
  assign q = ~l.d;
endmodule

module top (input logic [7:0] in, output logic [7:0] out);
  for (genvar i = 0; i < 2; i++) begin : g
    lane_if lane ();
    assign lane.d = in[i*4 +: 4];
    inv4 u (.l(lane), .q(out[i*4 +: 4]));
  end
endmodule
