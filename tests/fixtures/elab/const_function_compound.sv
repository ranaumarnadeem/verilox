// @test: elab
// @desc: compound assignments in constant functions use the wider operand, shifts keep their amount, and arguments go by name or default
// @lrm: 13.4.3, 11.4.1, 11.6.1, 13.5.3, 13.5.4
// @top: top
module top;
  function automatic logic [7:0] divide(input logic [7:0] x);
    divide = x;
    divide /= 300;
    divide += 5;
    divide %= 16'd259;
  endfunction
  function automatic logic signed [7:0] mixed(input logic signed [7:0] x);
    mixed = x;
    mixed /= 8'd3;
  endfunction
  function automatic logic [7:0] shift(input logic [7:0] x);
    shift = x;
    shift <<= 3'd7 + 3'd2;
  endfunction
  function automatic int sub(input int x, input int y = 3);
    return x - y;
  endfunction
  localparam logic [7:0] Divided = divide(200);
  localparam logic [7:0] Mixed = mixed(-9);
  localparam logic [7:0] Shifted = shift(3);
  localparam int Named = sub(.y(1), .x(10));
  localparam int Default = sub(10);
endmodule
