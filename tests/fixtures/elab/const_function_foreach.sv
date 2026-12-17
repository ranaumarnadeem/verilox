// @test: elab
// @desc: a constant function loops with foreach, with break and over two dimensions; SUM=10 FIRST=2 ALL=21
// @lrm: 13.4.3, 12.7.3, 12.8
// @top: top
module top;
  typedef int four_t[4];
  typedef int grid_t[2][3];
  function automatic int sum(input four_t v);
    sum = 0;
    foreach (v[i]) sum += v[i];
  endfunction
  function automatic int first(input logic [3:0] v);
    first = -1;
    foreach (v[i])
      if (v[i]) begin
        first = i;
        break;
      end
  endfunction
  function automatic int all(input grid_t g);
    all = 0;
    foreach (g[i, j]) all += g[i][j];
  endfunction
  localparam four_t V = '{1, 2, 3, 4};
  localparam grid_t G = '{'{1, 2, 3}, '{4, 5, 6}};
  localparam int SUM = sum(V);
  localparam int FIRST = first(4'b0110);
  localparam int ALL = all(G);
endmodule
