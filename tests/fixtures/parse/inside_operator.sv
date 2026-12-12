// @test: parse
// @desc: inside with single values, ranges and unpacked arrays
// @lrm: 11.4.13
module m (input logic [7:0] a, output logic y0, y1);
  localparam logic [7:0] SET [3] = '{8'd1, 8'd2, 8'd3};
  assign y0 = a inside {8'd0, [8'd10:8'd20], 8'hFF};
  assign y1 = a inside {SET};
endmodule
