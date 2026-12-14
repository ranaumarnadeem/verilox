// @test: dataflow
// @desc: array assignment patterns with defaults, index keys and replication become concatenations
// @lrm: VLX-DATAFLOW, 10.9
// @top: top
module top (
    input  logic       clk,
    input  logic       rst,
    input  logic [3:0] d,
    output logic [3:0] q   [4],
    output logic [3:0] lut [4],
    output logic [7:0] bits,
    output logic [7:0] pair
);
  logic [1:0][3:0] twice;
  always_ff @(posedge clk)
    if (rst) q <= '{default: '0};
    else q <= '{d, ~d, 4'h1, 4'h2};
  assign lut = '{0: d, 3: 4'hf, default: 4'h0};
  assign bits = '{7: d[3], 0: d[0], default: 1'b0};
  assign twice = '{2{d}};
  assign pair = twice;
endmodule
