// @test: parse
// @desc: class handles of a specialization, typed constructors and shallow copies parse in a module
// @lrm: VLX-VERIF-SKIP
// @expect: warning
// @diag: W-VERIF-SKIP
class item;
  int v;
endclass

class box #(int W = 8);
  bit [W-1:0] v;
  function new(int init = 0);
    v = init;
  endfunction
endclass

module m (input logic a, output logic y);
  item i, j;
  box #(4) b4;
  initial begin
    i = item::new;
    b4 = box#(.W(4))::new(3);
    j = new i;
  end
  assign y = a;
endmodule
