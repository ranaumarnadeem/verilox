// @test: parse
// @desc: explicitly empty named connections and empty positional slots
// @lrm: 23.3.2
module leaf (input logic a, b, output logic y, z);
  assign y = a;
  assign z = b;
endmodule

module m (input logic a, output logic y0, y1);
  leaf u0 (.a(a), .b(), .y(y0), .z());
  leaf u1 (a, , y1, );
endmodule
