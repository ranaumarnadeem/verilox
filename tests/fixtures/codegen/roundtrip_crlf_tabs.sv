// @test: codegen
// @desc: CST printer reproduces CRLF line endings, tabs (a trailing one included) and a form feed byte for byte
// @lrm: VLX-ROUNDTRIP, 5.3
module m (
	input  logic a,
	output logic y
);
	assign y =	~a;	

endmodule
