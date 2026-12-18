// @test: elab
// @desc: a constant function returns at the width of its result, and case and inside compare at the widest operand, with the sign of all of them
// @lrm: 13.4.3, 11.6.1, 12.5, 12.5.1, 11.4.13
// @top: top
module top;
  function automatic logic [8:0] carry(input logic [7:0] a, b);
    return a + b;
  endfunction
  function automatic int pick(input logic [3:0] a, b);
    case (a * b)
      225: return 1;
      1: return 2;
      default: return 3;
    endcase
  endfunction
  function automatic int sign(input logic signed [3:0] a);
    case (a)
      8'd15: return 1;
      -8'sd1: return 2;
      default: return 3;
    endcase
  endfunction
  function automatic int first(input logic [3:0] a);
    casez (a)
      4'b???1: return 0;
      4'b??1?: return 1;
      default: return 9;
    endcase
  endfunction
  localparam int Carry = carry(8'd200, 8'd100);
  localparam int Pick = pick(4'd15, 4'd15);
  localparam int Sign = sign(-4'sd1);
  localparam int First = first(4'b0110);
  localparam bit Member = (4'd15 + 4'd1) inside {[16:20]};
  localparam bit Filled = '1 inside {1, 3};
endmodule
