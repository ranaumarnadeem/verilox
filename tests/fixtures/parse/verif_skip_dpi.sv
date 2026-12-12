// @test: parse
// @desc: DPI import and export declarations are skipped
// @lrm: VLX-VERIF-SKIP
// @expect: warning
// @diag: W-VERIF-SKIP
module m (input logic a, output logic y);
  import "DPI-C" function int c_model(input int x);
  export "DPI-C" function sv_hook;
  function void sv_hook();
  endfunction
  assign y = a;
endmodule
