// @test: dataflow
// @desc: a write partly past the end of a vector keeps the bits inside, and an index past an element or member does not reach the next one
// @lrm: VLX-DATAFLOW, 11.5.1, 7.4.6
// @top: top
module top (
    input  logic [1:0]      i,
    input  logic [2:0]      j,
    input  logic [1:0]      d,
    input  logic [3:0]      q,
    output logic [3:0]      up,
    output logic [3:0]      down,
    output logic [3:0]      steps,
    output logic [1:0][3:0] elem,
    output struct packed {logic hi; logic [3:0] mid;} pair
);
  always_comb begin
    up = q;
    up[i +: 2] = d;
    down = q;
    down[i -: 2] = d;
    for (int k = 0; k < 4; k += 3) steps[k +: 3] = {d, i[0]};
    elem = {q, q};
    elem[0][j] = d[0];
    pair = {d[1], q};
    pair.mid[j +: 2] = d;
  end
endmodule
