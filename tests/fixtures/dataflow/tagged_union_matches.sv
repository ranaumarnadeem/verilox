// @test: dataflow
// @desc: tagged values put the tag above the right-justified member; case matches, if matches with &&& and ?: matches test the tag and constants and bind pattern variables to member bits
// @lrm: VLX-DATAFLOW, 7.3.2, 11.9, 12.6.1, 12.6.2, 12.6.3
// @top: top
typedef union tagged packed {
  void None;
  logic [3:0] Small;
  struct packed { logic [1:0] hi; logic [5:0] lo; } Pair;
} item_t;

module top (input logic [3:0] a, input item_t i, output item_t o1, o2,
            output logic [7:0] y, z, output logic w);
  always_comb begin
    o1 = tagged Small (a);
    o2 = tagged Pair '{2'd1, {2'b0, a}};
    case (i) matches
      tagged Small .s: y = {4'b0, s};
      tagged Pair '{2'd3, .l}: y = {2'b0, l};
      tagged Pair .p &&& p.hi == 2'd1: y = {p.hi, p.lo};
      default: y = 8'hff;
    endcase
    if (i matches tagged Small .s &&& s != 4'd0) z = {s, s};
    else z = 8'd0;
    w = i matches tagged Small .s ? s[0] : 1'b0;
  end
endmodule
