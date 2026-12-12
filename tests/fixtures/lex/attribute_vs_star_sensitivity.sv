// @test: lex
// @desc: @(*) and @ (*) are sensitivity lists, (* full_case *) is an attribute
// @lrm: 5.12, 9.4.2
module m (input logic [1:0] s, input logic a, output logic y, z);
  always @(*) y = a;
  always @ (*)
    (* full_case *)
    case (s)
      2'd0: z = a;
      default: z = 1'b0;
    endcase
endmodule
