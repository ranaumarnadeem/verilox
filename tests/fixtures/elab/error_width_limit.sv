// @test: elab
// @desc: a dimension or packed type wider than 2^24 - 1 bits is an error and is dropped, so nothing that wide is built
// @lrm: 7.4.1
// @expect: error
// @diag: E-WIDTH-LIMIT
// @top: top
module top (output logic y);
  logic [(1 << 24) - 1:0] wide;
  logic [4095:0][4095:0] square;
  typedef struct packed { logic [(1 << 23) - 1:0] a, b, c; } wide_t;
  wide_t record;
  logic [7:0] fine;
  assign wide = '1;
  assign y = fine[0];
endmodule
