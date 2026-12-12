// @test: lex
// @desc: time literals with every unit, integer and real values
// @lrm: 5.8
`timescale 1fs/1fs
module m;
  initial begin
    #1s; #10ms; #2.5us; #100ns; #3ps; #7fs;
  end
endmodule
