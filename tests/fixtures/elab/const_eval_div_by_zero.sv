// @test: elab
// @desc: / and % by zero give x; stored in 2-state int the x becomes 0, in 4-state integer it stays x
// @lrm: 11.4.2, VLX-CONST
// @top: top
module top (output logic [7:0] y);
  localparam logic [7:0] Q = 8'd10 / 8'd0;  // 8'hxx
  localparam logic [7:0] R = 8'd10 % 8'd0;  // 8'hxx
  localparam integer     J = 10 / 0;        // 32'hxxxxxxxx
  localparam int         I = 10 / 0;        // 0
  assign y = Q;
endmodule
