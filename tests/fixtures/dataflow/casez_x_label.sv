// @test: dataflow
// @desc: an x in a label of a casez only matches an x, so the item is never taken; a casex ignores it
// @lrm: VLX-DATAFLOW, 12.5.1
// @top: top
module top (input logic [1:0] s, input logic a, b, output logic y, z);
  always_comb
    casez (s)
      2'b1x: y = a;
      default: y = b;
    endcase
  always_comb
    casex (s)
      2'b1x: z = a;
      default: z = b;
    endcase
endmodule
