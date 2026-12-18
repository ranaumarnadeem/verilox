// @test: dataflow
// @desc: a streaming concatenation on the left side of an assignment drives its operands, << in reverse order of the slices
// @lrm: VLX-DATAFLOW, 11.4.14.2, 11.4.14.3
// @top: top
module top (
    input  logic [7:0] a,
    output logic [7:0] swapped,
    output logic [4:0] hi,
    output logic [2:0] lo,
    output logic [3:0] left
);
  assign {<<4{swapped}} = a;
  always_comb begin
    {<<3{hi, lo}} = a;
    {>>{left}} = a;
  end
endmodule
