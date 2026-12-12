// @test: parse
// @desc: return, break and continue in functions and loops
// @lrm: 12.8
module m (input logic [7:0] a, output logic [3:0] y);
  function automatic logic [3:0] first_one(logic [7:0] v);
    for (int i = 0; i < 8; i++) begin
      if (!v[i]) continue;
      return i[3:0];
    end
    return 4'hF;
  endfunction
  always_comb begin
    y = first_one(a);
    for (int j = 0; j < 4; j++) if (a[j]) break;
  end
endmodule
