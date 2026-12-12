// @test: parse
// @desc: skip region ends at the right endclass despite nested endfunction/endtask/endclass in strings
// @lrm: VLX-VERIF-SKIP
// @expect: warning
// @diag: W-VERIF-SKIP
class scoreboard;
  int count;
  function void add();
    count++;
  endfunction
  task automatic wait_n(int n);
    repeat (n) #1;
  endtask
  function string name();
    return "endclass endmodule";
  endfunction
endclass

module m (input logic a, output logic y);
  assign y = a;
endmodule
