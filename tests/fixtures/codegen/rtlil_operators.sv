// @test: codegen
// @desc: operators become cells at their context width and signedness
// @lrm: VLX-RTLIL, 11.6.1, 11.8.2
// @top: top
module top (
    input  logic [3:0]        a,
    input  logic [3:0]        b,
    input  logic signed [3:0] s,
    input  logic              c,
    output logic [4:0]        sum,
    output logic              lt,
    output logic [7:0]        sext,
    output logic [7:0]        mixed,
    output logic              any,
    output logic              hit,
    output logic [3:0]        pick
);
  assign sum = a + b;
  assign lt = s < $signed(b);
  assign sext = s;
  assign mixed = {a, 2'b01, {2{c}}};
  assign any = |a && !c;
  assign hit = a ==? 4'b1?0?;
  assign pick = c ? a >> b[1:0] : ~b;
endmodule
