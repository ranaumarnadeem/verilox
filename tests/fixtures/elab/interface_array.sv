// @test: elab
// @desc: array of interface instances, one per generate iteration
// @lrm: 25.3
// @top: top
interface ch_if;
  logic [3:0] d;
endinterface

module top (input logic [3:0] in [2], output logic [3:0] out [2]);
  ch_if ch [2] ();
  for (genvar i = 0; i < 2; i++) begin : g
    assign ch[i].d = in[i];
    assign out[i]  = ch[i].d;
  end
endmodule
