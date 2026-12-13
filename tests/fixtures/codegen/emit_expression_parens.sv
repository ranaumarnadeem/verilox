// @test: codegen
// @desc: normalized emitter keeps the parentheses that precedence and associativity need (keep_*) and drops the rest (drop_*)
// @lrm: VLX-EMIT, 11.3
module m (input logic [7:0] a, b, c, input logic s,
          output logic [7:0] keep_sum_in_mul, drop_mul_in_sum, keep_sub_on_right, keep_cond_in_cond,
          output logic drop_cmp_in_and);
  assign keep_sum_in_mul   = (a + b) * c;
  assign drop_mul_in_sum   = a + (b * c);
  assign keep_sub_on_right = a - (b - c);
  assign keep_cond_in_cond = (s ? a : b) ? c : a;
  assign drop_cmp_in_and   = (a == b) && (b != c);
endmodule
