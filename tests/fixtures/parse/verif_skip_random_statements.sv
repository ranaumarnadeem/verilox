// @test: parse
// @desc: randcase, with a case in an arm, and randsequence are skipped as statements
// @lrm: VLX-VERIF-SKIP
// @expect: warning
// @diag: W-VERIF-SKIP
module m (input logic a, output logic y);
  int x;
  initial begin
    randcase
      1: x = 1;
      2: case (x)
           0: x = 2;
           default: x = 3;
         endcase
    endcase
    randsequence (main)
      main : first second;
      first : { x = 4; };
      second : { x = 5; };
    endsequence
  end
  assign y = a;
endmodule
