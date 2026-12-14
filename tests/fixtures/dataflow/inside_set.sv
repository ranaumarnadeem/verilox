// @test: dataflow
// @desc: inside becomes equality, wildcard and range comparisons joined by ||
// @lrm: VLX-DATAFLOW, 11.4.13
// @top: top
module top (
    input  logic [1:0] op,
    input  logic [7:0] addr,
    input  logic [3:0] pattern,
    input  logic [3:0] v,
    output logic       is_write,
    output logic       in_window,
    output logic       above,
    output logic       hit
);
  localparam logic [1:0] WRITE = 2'd1, SET = 2'd2, CLEAR = 2'd3;
  assign is_write = op inside {WRITE, SET, CLEAR};
  assign in_window = addr inside {[8'h10 : 8'h1f], 8'h40};
  assign above = addr inside {[8'hf0 : $]};
  assign hit = v inside {pattern, 4'b1?0?};
endmodule
