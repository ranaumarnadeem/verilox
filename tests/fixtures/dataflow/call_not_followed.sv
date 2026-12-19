// @test: dataflow
// @desc: a task that calls itself is followed one level and its inner call is reported, as what it assigns has no driver
// @lrm: VLX-DATAFLOW, 13.3, 13.4.2
// @top: top
// @expect: warning
// @diag: W-UNFOLLOWED
module top (input logic [3:0] a, output logic [7:0] y);
  task automatic count(input logic [3:0] n, inout logic [7:0] acc);
    if (n != 0) begin
      acc = acc + 1;
      count(n - 1, acc);
    end
  endtask
  always_comb begin
    y = 0;
    count(a, y);
  end
endmodule
