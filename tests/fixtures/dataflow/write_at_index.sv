// @test: dataflow
// @desc: a combinational write at a run-time index changes every element the index can name; no memory
// @lrm: VLX-DATAFLOW, 7.4.6, 10.4.1
// @top: top
module top (
  input  logic       set,
  input  logic       i,
  input  logic [3:0] q,
  output logic [3:0] d
);
  always_comb begin
    d = q;
    if (set) d[i] = 1'b1;
  end
endmodule
