// @test: elab
// @desc: b.ready is not in modport dst, so it is undeclared through the port; b.valid and b.data still resolve
// @lrm: 25.5
// @top: top
// @expect: error
// @diag: E-UNDECLARED
interface bus_if;
  logic       valid, ready;
  logic [7:0] data;
  modport src (output valid, data, input ready);
  modport dst (input valid, data);
endinterface

module sink (bus_if.dst b, output logic [7:0] q, output logic r);
  assign q = b.valid ? b.data : 8'h00;
  assign r = b.ready;
endmodule

module top (output logic [7:0] q, output logic r);
  bus_if bus ();
  assign bus.valid = 1'b1;
  assign bus.data  = 8'h5A;
  assign bus.ready = 1'b0;
  sink u (.b(bus.dst), .q(q), .r(r));
endmodule
