// @test: elab
// @desc: 1024 conditions in one `?:` chain and in one `else if` chain, which nest in their last branch but do not reach the nesting limit
// @lrm: 11.4.11, 12.4.1
// @top: top
`define P8(n) `P(n) `P(n + 1) `P(n + 2) `P(n + 3) `P(n + 4) `P(n + 5) `P(n + 6) `P(n + 7)
`define P64(n) `P8(n) `P8(n + 8) `P8(n + 16) `P8(n + 24) `P8(n + 32) `P8(n + 40) `P8(n + 48) `P8(n + 56)
`define P256(n) `P64(n) `P64(n + 64) `P64(n + 128) `P64(n + 192)
`define P1024 `P256(0) `P256(256) `P256(512) `P256(768)
`define P(n) At == n ? (n) * 3 :
module leaf #(parameter int At = 0) (output logic [15:0] y);
  localparam int Picked = `P1024 -1;
`undef P
`define P(n) else if (at == n) return (n) * 5;
  function automatic int tested(int at);
    if (at < 0) return -2;
    `P1024
    else return -1;
  endfunction
  localparam int Tested = tested(At);
  assign y = 16'(Picked);
endmodule
module top (output logic [15:0] a, b, c);
  leaf #(3) first (.y(a));
  leaf #(1023) last (.y(b));
  leaf #(1024) none (.y(c));
endmodule
