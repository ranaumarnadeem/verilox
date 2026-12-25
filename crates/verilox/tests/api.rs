// SPDX-License-Identifier: Apache-2.0
//! The signatures of the entry points and the auto traits of the value
//! types: changing either stops this file from compiling.

use verilox::rewrite::RewriteError;
use verilox::span::{FileId, SourceDb, Span};
use verilox::syntax::SyntaxNode;
use verilox::{analysis, codegen, diag, elab, hir, syntax, value};

#[test]
fn entry_points_keep_their_signatures() {
    let _: fn(&verilox::Sources) -> Result<verilox::Compiled, verilox::CompileError> =
        verilox::compile;
    let _: fn(&verilox::Compiled) -> hir::Library = verilox::Compiled::library;
    let _: fn(&mut SourceDb, FileId, &syntax::Options) -> syntax::Preprocessed = syntax::preprocess;
    let _: fn(&SourceDb, &syntax::Preprocessed, &syntax::ParseOptions) -> syntax::Parse =
        syntax::parse;
    let _: fn(&hir::Library, &elab::Options) -> elab::Design = elab::elaborate;
    let _: fn(&elab::Design) -> String = elab::to_json;
    let _: fn(&elab::Design) -> String = elab::to_text;
    let _: fn(&elab::Design) -> analysis::Dataflow = analysis::analyze;
    let _: fn(&elab::Design, &analysis::Dataflow, &dyn Fn(Span) -> String) -> String =
        analysis::to_json;
    let _: fn(&elab::Design, &analysis::Dataflow, &dyn Fn(Span) -> String) -> String =
        analysis::to_text;
    let _: fn(&elab::Design, &analysis::Dataflow) -> String = analysis::to_dot;
    let _: fn(&elab::Design, &analysis::Dataflow) -> Vec<analysis::StateMachine> =
        analysis::state_machines;
    let _: fn(&analysis::Dataflow, elab::SignalId) -> analysis::FanIn = analysis::Dataflow::fan_in;
    let _: fn(&elab::Design, elab::SignalId, u32, u32) -> String = analysis::signal_name;
    let _: fn(&SyntaxNode) -> String = codegen::emit;
    let _: fn(&elab::Design, &hir::Library) -> codegen::Verilog = codegen::emit_elaborated;
    let _: fn(&syntax::Parse, &syntax::Preprocessed, FileId) -> String = codegen::reprint;
    let _: Finish = verilox::rewrite::Rewriter::finish;
}

type Finish = fn(verilox::rewrite::Rewriter, &verilox::Compiled) -> Result<Edited, RewriteError>;
type Edited = Vec<(std::path::PathBuf, String)>;

fn send_sync<T: Send + Sync + 'static>() {}

#[test]
fn value_types_are_send_and_sync() {
    send_sync::<verilox::Sources>();
    send_sync::<verilox::CompileError>();
    send_sync::<verilox::Compiled>();
    send_sync::<Span>();
    send_sync::<FileId>();
    send_sync::<SourceDb>();
    send_sync::<diag::Diagnostic>();
    send_sync::<diag::Code>();
    send_sync::<syntax::Options>();
    send_sync::<syntax::ParseOptions>();
    send_sync::<syntax::SyntaxKind>();
    send_sync::<syntax::Preprocessed>();
    send_sync::<syntax::Parse>();
    send_sync::<value::LogicVec>();
    send_sync::<elab::Options>();
    send_sync::<elab::Design>();
    send_sync::<elab::Instance>();
    send_sync::<elab::InstanceId>();
    send_sync::<elab::SignalId>();
    send_sync::<elab::Signal>();
    send_sync::<elab::Port>();
    send_sync::<elab::Param>();
    send_sync::<elab::Ty>();
    send_sync::<elab::Value>();
    send_sync::<elab::ir::Process>();
    send_sync::<analysis::Dataflow>();
    send_sync::<analysis::Driver>();
    send_sync::<analysis::Node>();
    send_sync::<analysis::StateMachine>();
    send_sync::<verilox::rewrite::Rewriter>();
    send_sync::<verilox::rewrite::RewriteError>();
}
