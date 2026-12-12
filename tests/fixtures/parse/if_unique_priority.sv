// @test: parse
// @desc: unique if, unique0 if and priority if with else-if chains
// @lrm: 12.4.2
module m (input logic [1:0] s, input logic a, output logic y, z, w);
  always_comb begin
    unique if (s == 0) y = a;
    else if (s == 1)   y = ~a;
    else               y = 1'b0;
    unique0 if (s[0])  z = a;
    priority if (s[1]) w = a;
    else               w = 1'b0;
  end
endmodule
