// @test: dataflow
// @desc: a call of a function of an interface keeps its name and is reported, as what it reads is missing
// @lrm: VLX-DATAFLOW, 13.4, 25.3
// @top: top
// @expect: warning
// @diag: W-UNFOLLOWED
interface bus_if;
  logic [7:0] key;
  function automatic logic [7:0] mix(input logic [7:0] x);
    return x ^ key;
  endfunction
endinterface
module top (input logic [7:0] a, b, output logic [7:0] y);
  bus_if bus ();
  assign bus.key = b;
  wire [7:0] mixed = bus.mix(a);
  assign y = mixed;
endmodule
