// @test: dataflow
// @desc: an instance array splits a connection as wide as all instances together, so each instance drives its own slice and nothing has two drivers
// @lrm: VLX-DATAFLOW, 23.3.3.5
// @top: top
module pass2 (input logic [1:0] d, output logic [1:0] q);
  assign q = d;
endmodule

module top (input logic [5:0] d, input logic [1:0] s, output logic [5:0] q, output logic [5:0] r);
  pass2 p [0:2] (.d(d), .q(q));
  pass2 t [2:0] (.d(s), .q(r));
endmodule
