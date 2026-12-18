// @test: dataflow
// @desc: a select whose index is a call on a signal stays a run-time select, though the call has a value when the signal is unknown
// @lrm: VLX-DATAFLOW, 11.5.1, 13.4
// @top: top
module top (input logic [1:0] op, input logic [3:0] rdy, output logic y);
  function automatic logic [1:0] group(logic [1:0] o);
    unique case (o)
      2'd0, 2'd1: return 2'd0;
      2'd2: return 2'd1;
      default: return 2'd2;
    endcase
  endfunction
  assign y = rdy[group(op)];
endmodule
