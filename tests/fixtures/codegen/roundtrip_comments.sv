// @test: codegen
// @desc: CST printer reproduces the input byte for byte, comments and odd spacing included
// @lrm: VLX-ROUNDTRIP, 5.4
module   m (  input logic a ,   // weird spacing on purpose
              output logic y );
  /* block
     comment */
  assign y =   ~a ;   // trailing comment
endmodule
