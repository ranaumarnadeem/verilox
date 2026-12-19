// @test: dataflow
// @desc: a call of a function of an interface is followed and reads the signals of the interface
// @lrm: VLX-DATAFLOW, 13.4, 25.3
// @top: top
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
