// @test: parse
// @desc: patterns in case matches items with &&& guards, if conditions and conditional operators: variables, wildcards, constants, tagged and struct patterns
// @lrm: 12.6.1, 12.6.2, 12.6.3
module m (input logic [9:0] sel, output logic [7:0] y);
  typedef union tagged packed {
    logic [3:0] A;
    struct packed { logic [1:0] hi; logic [5:0] lo; } B;
  } u_t;
  u_t u;
  assign u = sel;
  always_comb begin
    casez (u) matches
      tagged A .a &&& a != 0: y = {4'b0, a};
      tagged B '{hi: 2'b1?, lo: .*}: y = 8'd1;
      tagged B '{.h, .l}: y = {h, l};
      default: y = '0;
    endcase
    if (u matches tagged A .a &&& a[0]) y = 8'd2;
    y = u matches tagged B '{2'd0, .l} ? {2'b0, l} : y;
  end
endmodule
