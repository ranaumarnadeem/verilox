// @test: elab
// @desc: unnamed blocks are genblk1, genblk02 (genblk2 is taken) and genblk4 (named g still counts)
// @lrm: 27.6
// @top: top
module top (input logic [3:0] a, output logic [3:0] y);
  localparam int genblk2 = 0;

  if (1) begin               // construct 1: genblk1
    logic t;
    assign t = a[0];
    assign y[0] = t;
  end

  if (genblk2 == 0) begin    // construct 2: genblk02, because genblk2 is already declared
    logic t;
    assign t = a[1];
    assign y[1] = t;
  end else begin
    assign y[1] = 1'b0;
  end

  for (genvar i = 2; i < 3; i++) begin : g  // construct 3, explicitly named
    assign y[i] = a[i];
  end

  for (genvar i = 3; i < 4; i++) begin      // construct 4: genblk4[3]
    logic t;
    assign t = a[i];
    assign y[i] = t;
  end
endmodule
