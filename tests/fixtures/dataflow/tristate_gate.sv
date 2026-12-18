// @test: dataflow
// @desc: bufif and notif gates drive their input while enabled and z otherwise
// @lrm: VLX-DATAFLOW, 28.3
// @top: top
module top (input logic a, b, en, output wire y, output wire z);
  bufif1 (y, a, en);
  bufif0 (y, b, en);
  notif1 n1 (z, a, en);
endmodule
