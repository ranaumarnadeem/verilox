// @test: parse
// @desc: empty and parenthesized port lists, macromodule, end labels
// @lrm: 23.2
module a;
endmodule

module b ();
endmodule : b

macromodule c;
endmodule : c
