// @test: codegen
// @desc: instances of a generate loop become cells with different names
// @lrm: VLX-RTLIL, 27.4, 23.6
// @top: top
module inv (input logic a, output logic y);
  assign y = ~a;
endmodule
module top (input logic [1:0] a, output logic [1:0] y);
  for (genvar g = 0; g < 2; g++) begin : bits
    inv u (.a(a[g]), .y(y[g]));
  end
endmodule
