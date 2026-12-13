// @test: elab
// @desc: '1 fills every bit of its context (12 bits here), unlike 1'b1, and is 1 bit when self-determined
// @lrm: 5.7.1, 11.6
// @top: top
module top (output logic [11:0] y, output logic [3:0] n);
  localparam logic [11:0] ONES  = '1;         // 12'hFFF
  localparam logic [11:0] ONE_B = 1'b1;       // 12'h001: a sized literal is zero-extended
  localparam logic [11:0] SUM   = 4'h0 + '1;  // 12'hFFF: '1 takes the 12-bit context width
  localparam int          SELF  = $bits('1);  // 1
  assign y = '1;
  assign n = '1;
endmodule
