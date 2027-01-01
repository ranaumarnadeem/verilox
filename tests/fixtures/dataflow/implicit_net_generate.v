// @test: dataflow
// @desc: generate blocks see the implicit nets of assignments before them, and implicit nets have the default net type
// @lrm: VLX-DATAFLOW, 6.10, 22.8, 6.6.3, 27.4
// @top: top
module follow (input i, output o);
  assign o = i;
endmodule
`default_nettype wand
module both (input a, b, output y);
  assign t = a;
  assign t = b;
  assign y = t;
endmodule
`default_nettype wire
module top (input a, b, output [1:0] y, output c, d, w);
  assign n = a;
  assign {hi, lo} = {a, b};
  genvar i;
  for (i = 0; i < 2; i = i + 1) begin : g
    follow u (.i(n), .o(y[i]));
    follow v (.i(own), .o());
    assign own = i;
  end
  if (1) begin : h
    follow u (.i(hi), .o(c));
  end
  assign d = lo;
  both m (.a(a), .b(b), .y(w));
endmodule
