// @test: codegen
// @desc: normalized emitter keeps every literal's size, base, signedness and x/z digits instead of re-encoding it
// @lrm: VLX-EMIT, 5.7.1
module m (output logic [7:0] y_hex, y_oct, y_bin, y_xz, y_signed, y_unsized, y_fill,
          output logic [3:0] y_dec);
  assign y_hex     = 8'hA5;
  assign y_oct     = 8'o245;
  assign y_bin     = 8'b1010_0101;
  assign y_xz      = 8'bxx01_zz10;
  assign y_signed  = 8'sd5;
  assign y_unsized = 42;
  assign y_fill    = '1;
  assign y_dec     = 4'd9;
endmodule
