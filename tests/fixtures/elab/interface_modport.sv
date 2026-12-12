// @test: elab
// @desc: interface instance with W=16, modport directions on src/dst ports, b.data is 16 bits
// @lrm: 25.3, 25.5
// @top: top
interface bus_if #(parameter int W = 8) (input logic clk);
  logic [W-1:0] data;
  logic         valid, ready;
  modport src (output data, valid, input ready);
  modport dst (input data, valid, clk, output ready);
endinterface

module producer (bus_if.src b);
  assign b.valid = 1'b1;
  assign b.data  = '1;
endmodule

module consumer (bus_if.dst b, output logic [15:0] q);
  assign b.ready = b.valid;
  always_ff @(posedge b.clk) if (b.valid) q <= b.data;
endmodule

module top (input logic clk, output logic [15:0] q);
  bus_if #(.W(16)) bus (.clk(clk));
  producer u_p (.b(bus));
  consumer u_c (.b(bus), .q(q));
endmodule
