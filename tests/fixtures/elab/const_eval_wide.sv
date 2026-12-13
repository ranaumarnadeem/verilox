// @test: elab
// @desc: 200-bit parameter arithmetic: carry out of bit 199, borrow, multiply and divide past 64 bits
// @lrm: VLX-CONST
// @top: top
module top (output logic [199:0] y);
  localparam logic [199:0] ONE   = 200'd1;
  localparam logic [199:0] TOP   = ONE << 199;
  localparam logic [199:0] WRAP  = TOP + TOP;                   // 0: the carry is discarded
  localparam logic [200:0] CARRY = TOP + TOP;                   // 1 << 200: 201-bit context keeps it
  localparam logic [199:0] ALL1  = 200'd0 - ONE;                // 2**200 - 1
  localparam logic [199:0] PROD  = (ONE << 120) * (ONE << 70);  // 1 << 190
  localparam logic [199:0] QUOT  = TOP / (ONE << 150);          // 1 << 49
  assign y = PROD;
endmodule
