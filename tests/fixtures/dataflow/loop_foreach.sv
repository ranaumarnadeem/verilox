// @test: dataflow
// @desc: foreach visits each element, over several dimensions or with one left out
// @lrm: VLX-DATAFLOW, 12.7.3
// @top: top
module top (input logic [1:0] a[2], input logic [1:0] m[0:1][1:0], output logic [1:0] x, y, output logic [3:0] z);
  always_comb begin
    x = '0;
    foreach (a[i]) x = x ^ a[i];
    y = '0;
    foreach (m[i, , k]) y[k] = y[k] ^ m[i][1][k];
    foreach (m[i, j]) z[i * 2 + j] = &m[i][j];
  end
endmodule
