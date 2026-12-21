// @test: dataflow
// @desc: a while loop starts from the counter value a fully unrolled loop before it leaves
// @lrm: VLX-DATAFLOW, 12.7.4
// @top: top
module top (input logic [7:0] d, output logic [7:0] y);
  always_comb begin
    int i;
    y = 0;
    for (i = 0; i < 2; i++) y[i] = d[i];
    while (i < 4) begin
      y[i] = ~d[i];
      i++;
    end
    while (i < 6) begin
      y[i] = d[7 - i];
      i = i + 1;
    end
  end
endmodule
