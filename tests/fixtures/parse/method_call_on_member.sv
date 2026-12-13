// @test: parse
// @desc: method calls on members parse as calls with argument lists: t.first(), t.num(), t.next() in a two-variable for loop
// @lrm: 6.19.5, 12.7.1
module top (input logic [1:0] s, output logic y);
  typedef enum logic [1:0] {A, B, C} st_t;

  function automatic logic is_named(st_t sig);
    logic hit = 1'b0;
    for (int i = 0, st_t t = t.first(); i < t.num(); i += 1, t = t.next()) begin
      hit |= (sig === t);
    end
    return hit;
  endfunction

  assign y = is_named(st_t'(s));
endmodule
