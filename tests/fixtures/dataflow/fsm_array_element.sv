// @test: dataflow
// @desc: one state machine per element of an array of states; a counter and a tested bit of a vector are not state machines
// @lrm: VLX-DATAFLOW, 6.19, 7.4
// @top: top
module top (input logic clk, rst, input logic [1:0] req, output logic [1:0] ack);
  typedef enum logic {FREE, HELD} lock_t;
  lock_t lock [2];
  logic [1:0] count;
  logic [3:0] flags;
  always_ff @(posedge clk)
    for (int i = 0; i < 2; i++)
      if (rst) lock[i] <= FREE;
      else if (lock[i] == FREE) begin
        if (req[i]) lock[i] <= HELD;
      end else if (!req[i]) lock[i] <= FREE;
  always_ff @(posedge clk) begin
    if (count == 2) count <= 0;
    else count <= count + 1;
    if (flags[1] == 0) flags <= 4'b0010;
    else flags <= 4'b0100;
  end
  assign ack = {lock[1] == HELD, lock[0] == HELD} & {2{count[0] & flags[2]}};
endmodule
