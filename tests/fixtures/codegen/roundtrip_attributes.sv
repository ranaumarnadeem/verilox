// @test: codegen
// @desc: attribute instances on a module, a port, a declaration, an operator and a statement reprint byte for byte
// @lrm: VLX-ROUNDTRIP, 5.12
(* top_module, version = 2 *)
module m (input logic [1:0] sel, input logic a, b,
          (* mark_debug = "true" *) output logic y);
  (*keep*) logic t;
  assign t = a & (* fast *) b;
  always_comb begin
    (* parallel_case *) case (sel)
      2'd0:    y = a;
      2'd1:    y = t;
      default: y = b;
    endcase
  end
endmodule
