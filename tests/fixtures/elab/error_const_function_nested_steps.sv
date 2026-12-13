// @test: elab
// @desc: a constant function and the functions it calls share one step budget, so a call that never finishes inside a loop stops the whole evaluation once
// @lrm: 13.4.3
// @expect: error
// @diag: E-ELAB-LIMIT
// @top: top
module top (output logic [7:0] y);
  function automatic int spin(input int n);
    while (n > 0) n++;
    return n;
  endfunction

  function automatic int many(input int k);
    int s = 0;
    for (int i = 0; i < k; i++) s += spin(i + 1);
    return s;
  endfunction

  localparam int A = many(1000);
  assign y = 8'(A);
endmodule
