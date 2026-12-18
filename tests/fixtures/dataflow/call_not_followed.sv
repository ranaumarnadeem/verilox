// @test: dataflow
// @desc: a call whose body is out of reach is reported, as what it assigns has no driver
// @lrm: VLX-DATAFLOW, 13.3, 25.3
// @top: top
// @expect: warning
// @diag: W-UNFOLLOWED
interface bus_if;
  logic [7:0] data;
  task put(input logic [7:0] x);
    data = x;
  endtask
endinterface
module top (
    input  logic [7:0] a,
    output logic [7:0] y
);
  bus_if bus();
  always_comb begin
    y = a;
    bus.put(a);
  end
endmodule
