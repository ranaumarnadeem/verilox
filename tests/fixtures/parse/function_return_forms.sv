// @test: parse
// @desc: function result through return and through assignment to the function name
// @lrm: 13.4.1
module m (input logic [3:0] a, output logic [3:0] y, z);
  function automatic logic [3:0] inc_ret(logic [3:0] v);
    return v + 1;
  endfunction
  function automatic logic [3:0] inc_name(logic [3:0] v);
    inc_name = v + 1;
  endfunction
  assign y = inc_ret(a);
  assign z = inc_name(a);
endmodule
