// @test: dataflow
// @desc: a path into another top module is valid and not followed
// @expect: warning
// @diag: W-UNFOLLOWED
// @lrm: VLX-DATAFLOW, 23.6, 23.3.1
// @top: auto
module chip (input logic a, output logic y);
  logic seen;
  assign y = a & bench.enable;
endmodule
module bench;
  logic enable;
  initial begin
    enable = 1;
    chip.seen = 0;
    $printtimescale(chip);
  end
endmodule
