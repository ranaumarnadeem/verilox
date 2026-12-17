// @test: dataflow
// @desc: while and do-while run until a counter set before them reaches its bound, forever until its break
// @lrm: VLX-DATAFLOW, 12.7.4, 12.7.5, 12.7.6
// @top: top
module top (input logic [3:0] a, output logic [3:0] w, d, f);
  always_comb begin
    int i, j, k;
    w = '0;
    i = 3;
    while (i >= 0) begin
      w[i] = a[3 - i];
      i = i - 2;
    end
    d = '0;
    j = 0;
    do begin
      d[j] = a[j];
      j++;
    end while (j < 3);
    f = '0;
    k = 0;
    forever begin
      if (k == 2) break;
      f[k] = a[k];
      k++;
    end
  end
endmodule
