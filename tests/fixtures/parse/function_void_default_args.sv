// @test: parse
// @desc: void function, default argument values and named argument binding
// @lrm: 13.4.1, 13.5.3, 13.5.4
module m (input logic [7:0] a, output logic [7:0] y);
  function automatic logic [7:0] scale(logic [7:0] v, int shift = 1);
    return v << shift;
  endfunction
  function automatic void nop();
  endfunction
  always_comb begin
    nop();
    y = scale(.v(a)) | scale(a, 2);
  end
endmodule
