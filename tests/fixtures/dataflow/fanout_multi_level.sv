// @test: dataflow
// @desc: fan-out cone of a goes through u_mid and u_mid.u_leaf and reaches y only, not z
// @lrm: VLX-DATAFLOW
// @top: top
module leaf (input logic i, output logic o);
  assign o = ~i;
endmodule

module mid (input logic i, output logic o);
  leaf u_leaf (.i(i), .o(o));
endmodule

module top (input logic a, b, output logic y, z);
  mid u_mid (.i(a), .o(y));
  assign z = b;
endmodule
