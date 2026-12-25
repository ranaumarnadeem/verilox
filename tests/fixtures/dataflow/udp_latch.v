// @test: dataflow
// @desc: level rows of a primitive that keep the value make a latch, also when some rows are written as edges
// @lrm: VLX-DATAFLOW, 29.5, 29.7
// @top: top
primitive udp_latch (q, d, g);
  output q;
  reg q;
  input d, g;
  table
    *  0  : ? : -;
    ?  0  : ? : -;
    0 (01) : ? : 0;
    1 (01) : ? : 1;
    (?0) 1 : ? : 0;
    (?1) 1 : ? : 1;
  endtable
endprimitive

primitive udp_latch_r (output reg q, input d, g, r);
  table
    ? ? 1 : ? : 0;
    ? 0 0 : ? : -;
    0 1 0 : ? : 0;
    1 1 0 : ? : 1;
  endtable
endprimitive

module top (input d, g, r, output q, qr);
  udp_latch u_latch (q, d, g);
  udp_latch_r u_reset (qr, d, g, r);
endmodule
