// @test: elab
// @desc: an array member of an unpacked struct takes the bits of all its elements
// @lrm: 7.2, 13.4.3
// @top: top
module top;
  typedef struct {
    logic [7:0] x;
    logic [3:0] z [2];
  } pair_t;
  function automatic logic [15:0] joined();
    pair_t p;
    p.z[0] = 4'h3;
    p.z[1] = 4'h4;
    p.x = 8'h12;
    return {p.x, p.z[0], p.z[1]};
  endfunction
  localparam int Width = $bits(pair_t);
  localparam logic [15:0] Joined = joined();
endmodule
