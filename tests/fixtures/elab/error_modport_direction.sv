// @test: elab
// @desc: driving an input modport signal is an error
// @lrm: 25.5
// @top: top
// @expect: error
// @diag: E-MODPORT-DIR
interface bus_if;
  logic valid;
  modport dst (input valid);
endinterface

module sink (bus_if.dst b);
  assign b.valid = 1'b0;
endmodule

module top;
  bus_if bus ();
  sink u (.b(bus));
endmodule
