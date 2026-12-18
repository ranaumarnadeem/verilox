// @test: dataflow
// @desc: return and disable leave a task early; an output set on every path is no latch
// @lrm: VLX-DATAFLOW, 12.8, 9.6.2, 13.3
// @top: top
module top (
    input  logic [3:0] a,
    output logic [3:0] y,
    output logic [3:0] z,
    output logic [2:0] first
);
  task automatic pick(input logic [3:0] x, output logic [3:0] o);
    if (x[0]) begin
      o = 4'd1;
      return;
    end
    if (x[1]) begin
      o = 4'd2;
      disable pick;
    end
    o = x;
  endtask
  task automatic find(input int n, input logic [3:0] x, output logic [2:0] at);
    at = 3'd4;
    for (int i = 0; i < n; i++)
      if (x[i]) begin
        at = 3'(i);
        return;
      end
  endtask
  always_comb begin
    pick(a, y);
    pick(~a, z);
    find(2, a, first);
  end
endmodule
