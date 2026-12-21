// @test: parse
// @desc: type() operands of equality operators, as a case selector and as case items
// @lrm: 6.23
module m #(parameter type T = type(logic [11:0])) (output logic y);
  always_comb begin
    y = type(T) == type(logic [12:0]);
    case (type(T))
      type(logic [11:0]): y = 1'b1;
      default: ;
    endcase
  end
endmodule
