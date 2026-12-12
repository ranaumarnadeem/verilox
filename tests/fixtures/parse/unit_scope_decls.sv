// @test: parse
// @desc: typedef, localparam and function in the compilation-unit scope
// @lrm: 3.12.1
typedef logic [7:0] byte_t;
localparam int UNIT_W = 8;
function automatic byte_t swap(byte_t x);
  return {x[3:0], x[7:4]};
endfunction

module m (input byte_t a, output byte_t y);
  assign y = swap(a);
endmodule
