// @test: dataflow
// @desc: the nets of registers in modules that only store an input, split over several nets, partly open, and of modules that do more
// @lrm: VLX-DATAFLOW, 23.3.3
// @top: top
module dff #(parameter W = 1) (input logic clk, input logic [W-1:0] d, output logic [W-1:0] q);
  always_ff @(posedge clk) q <= d;
endmodule

module registered (input logic clk, input logic [3:0] d, output logic [3:0] q);
  logic [3:0] r;
  always_ff @(posedge clk) r <= d;
  assign q = r;
endmodule

module counter (input logic clk, load, input logic [3:0] d, output logic [3:0] q);
  always_ff @(posedge clk) if (load) q <= d; else q <= q + 1;
endmodule

module toggle (input logic clk, d, output logic q);
  always_ff @(posedge clk) if (q) q <= d;
endmodule

module top (input logic clk, load, input logic [3:0] d, output logic [3:0] a, b, c, y, output logic t);
  logic [1:0] low;
  logic valid;
  dff #(4) split (.clk, .d({d[0], load, d[3:2]}), .q({valid, a[0], low}));
  dff #(3) open (.clk, .d(d[2:0]), .q(a[3:1]));
  dff #(4) unused (.clk, .d(d), .q());
  registered named (.clk, .d(d), .q(b));
  counter count (.clk, .load, .d(d), .q(c));
  toggle own (.clk, .d(load), .q(t));
  assign y = {valid, low, 1'b0};
endmodule
