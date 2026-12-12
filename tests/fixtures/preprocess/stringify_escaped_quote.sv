// @test: preprocess
// @desc: `\`" produces an escaped quote inside a stringified argument
// @lrm: 22.5.1
`define MSG(x) `"x says `\`"hi`\`"`"
module m;
  localparam string S = `MSG(bob);
endmodule
