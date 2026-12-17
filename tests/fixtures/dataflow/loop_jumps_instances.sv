// @test: dataflow
// @desc: equal instances of a module with break are equal in all they hold
// @lrm: VLX-DATAFLOW, 12.8, 23.3.2
// @top: top
module first (input logic [2:0] a, output logic [2:0] y);
  always_comb begin
    y = '0;
    for (int i = 0; i < 3; i++) begin
      if (a[i]) break;
      y[i] = 1;
    end
  end
endmodule

module top (input logic [2:0] a, b, output logic [2:0] x, y);
  first u (.a(a), .y(x));
  first v (.a(b), .y(y));
endmodule
