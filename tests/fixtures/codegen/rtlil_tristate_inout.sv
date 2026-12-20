// @test: codegen
// @desc: modules that drive and read an inout pad share the net through their $tribuf cells
// @lrm: VLX-RTLIL, 6.6.1, 23.2.2
// @top: top
module pad (inout wire [1:0] p, input logic oe, input logic [1:0] d, output logic [1:0] q);
  assign p = oe ? d : 2'bz;
  assign q = p ^ 2'b01;
endmodule

module top (inout wire [1:0] bus, input logic oe1, oe2, input logic [1:0] d1, d2,
            output logic [1:0] q1, q2);
  pad a (.p(bus), .oe(oe1), .d(d1), .q(q1));
  pad b (.p(bus), .oe(oe2), .d(d2), .q(q2));
endmodule
