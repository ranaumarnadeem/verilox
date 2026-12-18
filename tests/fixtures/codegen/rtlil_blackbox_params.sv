// @test: codegen
// @desc: a black-box cell keeps the parameters written on it, strings as strings and unnamed ones by position
// @lrm: VLX-RTLIL, 23.10, 5.9
// @top: top
// @blackbox
// @diag: N-BLACKBOX
module top (input logic a, b, output logic y, z);
  VENDOR_CELL #(.MODE("TDP"), .WIDTH(4)) u (.i(a), .o(y));
  VENDOR_CELL #("SDP", 2) v (.i(b), .o(z));
endmodule
