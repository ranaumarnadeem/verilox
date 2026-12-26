// SPDX-License-Identifier: Apache-2.0
//! Long chains nest as deep as they are long. Whoever queries them has the
//! 1 MiB stack that Windows gives a main thread.

use std::collections::BTreeSet;
use std::fmt::Write;

use verilox::analysis::{state_machines, to_text, Dataflow, SignalBits};
use verilox::elab::{self, Design, Direction};
use verilox::rewrite::Rewriter;
use verilox::value::LogicVec;
use verilox::{codegen, Compiled, Sources};

const LENGTH: usize = 6000;

fn module(body: &str) -> String {
    format!(
        "module top (input clk, input [15:0] s, a, output reg [15:0] y, q);\n\
         {body}\nalways @(posedge clk) q <= y;\nendmodule\n"
    )
}

fn repeated(f: impl Fn(&mut String, usize) -> std::fmt::Result) -> Result<String, String> {
    let mut out = String::new();
    for i in 0..LENGTH {
        f(&mut out, i).map_err(|e| e.to_string())?;
    }
    Ok(out)
}

fn expect(what: &str, ok: bool) -> Result<(), String> {
    ok.then_some(()).ok_or(format!("wrong {what}"))
}

fn query(design: &Design, df: &Dataflow) -> Result<(), String> {
    let bits = |name: &str| SignalBits::find(design, name).ok_or(format!("no {name}"));
    let (a, s, y, q) = (
        bits("top.a")?,
        bits("top.s")?,
        bits("top.y")?,
        bits("top.q")?,
    );
    let none = BTreeSet::new();
    let read = df.fan_in_bits(y, &none).bits;
    expect("fan-in", read == [s, a])?;
    expect("fan-out", df.fan_out_bits(design, a, &none).contains(&q))?;
    expect("path", df.path(s, q, false).is_some_and(|p| p.len() == 2))?;
    expect("readers", df.readers_of_bits(a).count() == 1)?;
    expect("machines", state_machines(design, df).is_empty())?;
    expect("crossings", df.clock_crossings(design, &[]).is_empty())?;
    expect("clocks", df.clock_domains(&[]).len() == 1)?;
    expect("test issues", df.test_issues().is_empty())?;
    expect(
        "text",
        to_text(design, df, &|_| String::new()).len() > LENGTH,
    )?;
    let copy = df.clone();
    let value = &copy.drivers_of(y.signal).next().ok_or("no driver")?.value;
    expect("copy", value.width() == Some(16) && !value.has_z())?;
    let held = LogicVec::from_u64(16, 7, false);
    let fixed = df.with_constants(&[(s, held.clone()), (a, held)]);
    expect("constant", fixed.fan_in_bits(y, &none).bits.is_empty())
}

fn write(c: &Compiled) -> Result<(), String> {
    let long = |what: &str, text: &str| expect(what, text.len() > LENGTH);
    let design = c.design.clone();
    expect("hierarchy", elab::to_text(&design).contains("top"))?;
    expect("hierarchy as JSON", elab::to_json(&design).contains("top"))?;
    long("RTLIL", &codegen::emit_rtlil(&design).text)?;
    let library = c.library();
    long("Verilog", &codegen::emit_elaborated(&design, &library).text)?;
    long("source", &codegen::emit(&library.units[0].root))?;
    let mut edits = Rewriter::new();
    let edited = edits
        .rename(c, "top", "a", "renamed")
        .and_then(|()| edits.add_port(c, "top", Direction::In, "", "added"))
        .and_then(|()| edits.finish(c))
        .map_err(|e| e.to_string())?;
    let renamed = edited.first().map(|(_, text)| text.matches("renamed"));
    expect("rename", renamed.is_some_and(|m| m.count() > LENGTH))
}

fn check(body: String) -> Result<(), String> {
    let source = module(&body);
    let run = move || {
        let mut sources = Sources::default();
        sources.texts.push(("top.v".into(), source));
        let compiled = verilox::compile(&sources).map_err(|e| e.to_string())?;
        if compiled.has_errors() {
            return Err(format!("{:?}", compiled.diagnostics.first()));
        }
        query(&compiled.design, &compiled.dataflow())?;
        write(&compiled)?;
        let library = compiled.library();
        drop(compiled);
        expect("library", library.definitions.len() == 1)
    };
    let worker = std::thread::Builder::new().stack_size(1 << 20).spawn(run);
    let result = worker.map_err(|e| e.to_string())?.join();
    result.map_err(|_| "panic".to_string())?
}

#[test]
fn case_items() -> Result<(), String> {
    let items = repeated(|out, i| writeln!(out, "{i}: y = a ^ 16'd{i};"))?;
    check(format!(
        "always @* case (s)\n{items}default: y = a;\nendcase"
    ))
}

#[test]
fn else_if() -> Result<(), String> {
    let tests = repeated(|out, i| writeln!(out, "if (s == {i}) y = a ^ 16'd{i}; else"))?;
    check(format!("always @* {tests} y = a;"))
}

#[test]
fn conditional_operator() -> Result<(), String> {
    let choices = repeated(|out, i| writeln!(out, "s == {i} ? a ^ 16'd{i} :"))?;
    check(format!("always @* y = {choices} a;"))
}

#[test]
fn operands() -> Result<(), String> {
    let terms = repeated(|out, i| writeln!(out, "^ (a & 16'd{i})"))?;
    check(format!("always @* y = s {terms};"))
}
