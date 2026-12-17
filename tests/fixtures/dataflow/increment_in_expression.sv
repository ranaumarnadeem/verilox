// @test: dataflow
// @desc: i++ inside an expression gives the value before it and changes the variable, also in a loop condition
// @lrm: VLX-DATAFLOW, 11.4.2, 12.7.4
// @top: top
module top (input logic [3:0] a, output logic [3:0] y, z, n);
  always_comb begin
    int i, k;
    y = '0;
    i = 1;
    y[i++] = a[0];
    y[i++] = a[1];
    n = 4'(i);
    z = '0;
    k = 4;
    while (k-- > 1) z[k] = a[k];
  end
endmodule
