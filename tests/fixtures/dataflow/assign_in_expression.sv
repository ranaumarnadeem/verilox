// @test: dataflow
// @desc: an assignment in an expression runs before the statement, which reads the value it leaves
// @lrm: VLX-DATAFLOW, 11.3.6
// @top: top
module top (input logic [7:0] a, b, output logic [7:0] q, r, y, z, output logic [3:0] n);
  always_comb begin
    y = 0;
    if ((q = a + 1) > 8'd3) y = q;
    z = (r = b) + 8'd2;
    n = 4'd1;
    case ((n += a[3:0]))
      4'd5: z = 8'd9;
      default: ;
    endcase
  end
endmodule
