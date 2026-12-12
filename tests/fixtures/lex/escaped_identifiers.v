// @test: lex
// @desc: escaped identifiers end at whitespace and may contain any printable character
// @lrm: 5.6.1
module \top$level (input \a[0] , output \y.out );
  assign \y.out = \a[0] ;
endmodule
