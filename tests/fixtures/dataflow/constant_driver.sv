// @test: dataflow
// @desc: tie_lo, tie_hi and tie_id are reported as tied to constants; y is driven by a and is not
// @lrm: VLX-DATAFLOW
// @top: top
module top (input logic a, output logic y, tie_lo, tie_hi, output logic [7:0] tie_id);
  assign y      = a;
  assign tie_lo = 1'b0;
  assign tie_hi = 1'b1;
  assign tie_id = 8'hA5;
endmodule
