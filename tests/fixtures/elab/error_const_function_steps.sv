// @test: elab
// @desc: constant functions whose for and while loops never finish stop after the step budget with an error, and their calls are not constant
// @lrm: 13.4.3
// @expect: error
// @diag: E-ELAB-LIMIT
// @top: top
module top (output logic [7:0] y);
  function automatic int spin_for(input int n);
    for (int i = 0; i >= 0; i++) n = i;
    return n;
  endfunction

  function automatic int spin_while(input int n);
    while (n > 0) n++;
    return n;
  endfunction

  localparam int A = spin_for(1);
  localparam int B = spin_while(1);
  assign y = 8'(A + B);
endmodule
