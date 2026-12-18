// @test: codegen
// @desc: continuous assignments and port connections after a process read the variables, not the values inside the process
// @lrm: VLX-RTLIL, 10.3, 9.2.2.4
// @top: top
module inv (input logic i, output logic o);
  assign o = ~i;
endmodule

module top (input logic clk, a, en, d, output logic y, z, l);
  logic t, g;
  always_ff @(posedge clk) begin
    t = a;
  end
  always_latch begin
    if (en) g = d;
  end
  assign y = t;
  assign l = g;
  inv u (.i(t), .o(z));
endmodule
