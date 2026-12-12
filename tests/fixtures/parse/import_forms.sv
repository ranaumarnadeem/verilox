// @test: parse
// @desc: wildcard and explicit imports at unit and module scope, package export
// @lrm: 26.3, 26.6
package base_pkg;
  typedef logic [7:0] byte_t;
  localparam int K = 3;
endpackage

package wrap_pkg;
  import base_pkg::*;
  export base_pkg::byte_t;
endpackage

import base_pkg::K;
module m (output wrap_pkg::byte_t y);
  import base_pkg::*;
  assign y = byte_t'(K);
endmodule
