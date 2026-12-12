// @test: lex
// @desc: line and block comments kept as trivia, attribute instances (* *)
// @lrm: 5.4, 5.12
/* block comment with // inside */
module m (input logic a, output logic y); // trailing comment
  (* keep = "true" *) logic t;
  assign t = a; /* inline */ assign y = t;
endmodule
