// @test: codegen
// @desc: normalized emitter writes escaped names with their terminating space, also before , ; and )
// @lrm: VLX-EMIT, 5.6.1
module \top$mod (input wire \a[0] , output wire \y.out );
  wire \n-1 ;
  assign \n-1 = ~\a[0] ;
  assign \y.out = \n-1 ;
endmodule
