// @test: parse
// @desc: nettype declarations: a data type, a resolution function, a package-qualified function, another nettype
// @lrm: 6.6.7
// @diag: N-NONSYNTH
package p;
  function automatic real sum (input real d []);
    sum = 0.0;
    foreach (d[i]) sum += d[i];
  endfunction
  nettype real rnet;
endpackage
module m;
  nettype real rsum with p::sum;
  nettype p::rnet rnet2;
  rnet2 x;
endmodule
