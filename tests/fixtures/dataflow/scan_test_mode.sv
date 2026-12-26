// @test: dataflow
// @desc: with test mode and scan enable held at 1 every clock and reset comes from an input and the chain is whole
// @lrm: VLX-DATAFLOW, 9.4.2.2
// @top: top
// @expect: ok
// @constant: top.tm=1
// @constant: top.se=1
// @scan: top.so
module cell_ff (input logic clk, rst_n, d, si, se, output logic q);
  always_ff @(posedge clk or negedge rst_n)
    if (!rst_n) q <= 1'b0; else q <= se ? si : d;
endmodule
module icg (input logic clk, en, te, output logic gclk);
  logic q;
  always_latch if (!clk) q = en | te;
  assign gclk = clk & q;
endmodule
module top (input logic clk, rst_n, tm, se, si, en, d, output logic so, x, y);
  logic a, b, c, half, fast, slow, soft_n, lock;
  icg u_icg (.clk(clk), .en(en), .te(tm), .gclk(fast));
  assign slow = tm ? clk : half;
  assign soft_n = tm ? rst_n : rst_n & c;
  always_ff @(posedge clk) half <= ~half;
  cell_ff u_a (.clk(clk), .rst_n(rst_n), .d(d), .si(si), .se(se), .q(a));
  cell_ff u_b (.clk(fast), .rst_n(rst_n), .d(a & d), .si(a), .se(se), .q(b));
  always_latch if (!clk) lock = b;
  cell_ff u_c (.clk(slow), .rst_n(soft_n), .d(b), .si(lock), .se(se), .q(c));
  assign so = c, x = a ^ c, y = half;
endmodule
