// @test: elab
// @desc: a net assigned in an initial block, an always block or with ++ is an error; a variable is not
// @lrm: 10.3, 10.4
// @top: top
// @expect: error
// @diag: E-PROC-NET
module top (input logic a, output wire w, output logic v);
  wire [3:0] c;
  initial w = 1'b0;
  always @* begin
    v = a;
    c[0] = a;
  end
  initial c++;
endmodule
