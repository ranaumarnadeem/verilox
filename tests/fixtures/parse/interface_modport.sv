// @test: parse
// @desc: parameterized interface with modports, interface port, interface instance
// @lrm: 25.3, 25.5
interface bus_if #(parameter int W = 8) (input logic clk);
  logic [W-1:0] data;
  logic         valid, ready;
  modport src (output data, valid, input ready);
  modport dst (input data, valid, output ready);
endinterface

module producer (bus_if.src b);
  assign b.valid = 1'b1;
  assign b.data  = '0;
endmodule

module top (input logic clk);
  bus_if #(.W(16)) b (.clk(clk));
  producer u_p (.b(b));
endmodule
