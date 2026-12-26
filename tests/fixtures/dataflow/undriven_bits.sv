// @test: dataflow
// @desc: bits that are read although only other bits of the signal have a driver; bits that nobody reads and bits with an initial value are not reported, W-UNDRIVEN
// @lrm: VLX-DATAFLOW, 11.5.1
// @top: top
// @expect: warning
// @diag: W-UNDRIVEN
module top (input logic [3:0] a, input logic i, output logic x, y, z, w);
  logic [7:0] part, set;
  logic [1:0][3:0] lanes;
  struct packed { logic valid; logic [2:0] tag; } entry;
  assign part[3:0] = a;
  assign lanes[0] = a;
  assign entry.tag = a[2:0];
  initial set[7:4] = 4'd9;
  assign set[3:0] = a;
  assign x = part[2] & part[5];
  assign y = lanes[i][0];
  assign z = entry.valid;
  assign w = ^set;
endmodule
