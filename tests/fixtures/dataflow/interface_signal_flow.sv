// @test: dataflow
// @desc: bus.data is driven by u_tx through modport tx and loaded by u_rx through modport rx; fan-in of dst is src
// @lrm: VLX-DATAFLOW, 25.5
// @top: top
interface link_if;
  logic [7:0] data;
  modport tx (output data);
  modport rx (input data);
endinterface

module sender (link_if.tx port, input logic [7:0] src);
  assign port.data = src;
endmodule

module receiver (link_if.rx port, output logic [7:0] dst);
  assign dst = port.data;
endmodule

module top (input logic [7:0] src, output logic [7:0] dst);
  link_if  bus ();
  sender   u_tx (.port(bus), .src(src));
  receiver u_rx (.port(bus), .dst(dst));
endmodule
