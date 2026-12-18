// @test: elab
// @desc: a parameter without a type set from a string literal is a packed value of 8 bits a character
// @lrm: 6.20, 5.9
// @top: top
module leaf #(parameter Mode = "none") (input logic [7:0] d, output logic [7:0] y, output logic [31:0] w);
  localparam Tag = "ab";
  assign w = $bits(Mode) + $bits(Tag);
  always_comb begin
    case (Mode)
      "zeros": y = 8'h00;
      "ones": y = 8'hff;
      default: y = d;
    endcase
  end
endmodule

module top (input logic [7:0] d, output logic [7:0] a, b, output logic [31:0] wa, wb);
  leaf u (.d(d), .y(a), .w(wa));
  leaf #(.Mode("zeros")) v (.d(d), .y(b), .w(wb));
endmodule
