// SPDX-License-Identifier: Apache-2.0
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::PyDict;
use verilox::analysis::{self, signal_name, SignalBits};
use verilox::elab;
use verilox::value::{Bit, LogicVec};

use crate::{path, text, Design};

/// Registers and memories that one clock loads.
#[pyclass(module = "verilox", frozen, get_all)]
pub struct ClockDomain {
    clocks: Vec<String>,
    registers: Vec<String>,
    memories: Vec<String>,
}

#[pymethods]
impl ClockDomain {
    fn __repr__(&self) -> String {
        let (clocks, n) = (self.clocks.join(", "), self.registers.len());
        format!("<ClockDomain {clocks}, {n} registers>")
    }
}

/// What gets from the registers of one clock domain to those of another.
#[pyclass(module = "verilox", frozen, get_all)]
pub struct Crossing {
    kind: &'static str,
    source: Vec<String>,
    target: Vec<String>,
    source_clocks: Vec<String>,
    target_clocks: Vec<String>,
    protection: &'static str,
}

#[pymethods]
impl Crossing {
    fn __repr__(&self) -> String {
        let (source, target) = (self.source.join(", "), self.target.join(", "));
        let (kind, protection) = (self.kind, self.protection);
        format!("<Crossing {kind} {source} -> {target}, protection {protection}>")
    }
}

/// Registers that a scan test cannot control, for one reason.
#[pyclass(module = "verilox", frozen, get_all)]
pub struct TestIssue {
    kind: &'static str,
    source: String,
    registers: Vec<String>,
}

#[pymethods]
impl TestIssue {
    fn __repr__(&self) -> String {
        let (kind, source, n) = (self.kind, &self.source, self.registers.len());
        format!("<TestIssue {kind} {source}, {n} registers>")
    }
}

/// Registers through which a bit gets to a scan output.
#[pyclass(module = "verilox", frozen, get_all)]
pub struct ScanChain {
    start: String,
    complete: bool,
    bits: Vec<String>,
}

#[pymethods]
impl ScanChain {
    fn __repr__(&self) -> String {
        let (start, n) = (&self.start, self.bits.len());
        let end = if self.complete { "" } else { ", broken" };
        format!("<ScanChain from {start}, {n} bits{end}>")
    }
}

fn names(design: &elab::Design, bits: &[SignalBits]) -> Vec<String> {
    bits.iter().map(|b| b.name(design)).collect()
}

fn registers(design: &elab::Design, df: &analysis::Dataflow, indexes: &[usize]) -> Vec<String> {
    let name = |i: &usize| {
        let d = &df.drivers[df.registers[*i].driver];
        signal_name(design, d.signal, d.lsb, d.width)
    };
    indexes.iter().map(name).collect()
}

/// Bits by name, in the groups they are given in.
pub fn groups(design: &Design, names: &[Vec<String>]) -> PyResult<Vec<Vec<SignalBits>>> {
    let group = |g: &Vec<String>| g.iter().map(|name| design.bits(name)).collect();
    names.iter().map(group).collect()
}

pub fn domains(
    design: &elab::Design,
    df: &analysis::Dataflow,
    same: &[Vec<SignalBits>],
) -> Vec<ClockDomain> {
    let domain = |d: analysis::ClockDomain| ClockDomain {
        clocks: names(design, &d.clocks),
        registers: registers(design, df, &d.registers),
        memories: d.memories.iter().map(|m| path(design, *m)).collect(),
    };
    df.clock_domains(same).into_iter().map(domain).collect()
}

pub fn crossings(
    design: &elab::Design,
    df: &analysis::Dataflow,
    same: &[Vec<SignalBits>],
) -> Vec<Crossing> {
    let crossing = |c: analysis::Crossing| Crossing {
        kind: c.kind.as_str(),
        source: names(design, &c.from),
        target: names(design, &c.to),
        source_clocks: names(design, &c.from_clocks),
        target_clocks: names(design, &c.to_clocks),
        protection: c.protection.as_str(),
    };
    df.clock_crossings(design, same)
        .into_iter()
        .map(crossing)
        .collect()
}

pub fn test_issues(design: &elab::Design, df: &analysis::Dataflow) -> Vec<TestIssue> {
    let issue = |t: analysis::TestIssue| TestIssue {
        kind: t.kind.as_str(),
        source: text(design, &t.source),
        registers: registers(design, df, &t.registers),
    };
    df.test_issues().into_iter().map(issue).collect()
}

pub fn scan_chain(design: &elab::Design, df: &analysis::Dataflow, output: SignalBits) -> ScanChain {
    let chain = df.scan_chain(output);
    ScanChain {
        start: chain.start.name(design),
        complete: chain.complete,
        bits: names(design, &chain.bits),
    }
}

/// The bits a `dict` names, with their values.
pub fn constants(
    design: &Design,
    given: &Bound<'_, PyDict>,
) -> PyResult<Vec<(SignalBits, LogicVec)>> {
    let mut out = Vec::new();
    for (name, value) in given {
        let name: String = name.extract()?;
        let bits = design.bits(&name)?;
        let width = design.width(bits);
        let limit = 1i32.into_pyobject(given.py())?.lshift(width)?;
        let fits = value.lt(&limit)? && value.ge(limit.neg()?.floor_div(2)?)?;
        if !fits {
            let message = format!("{value} does not fit in the {width} bits of '{name}'");
            return Err(PyValueError::new_err(message));
        }
        let digits: String = value
            .bitand(limit.sub(1)?)?
            .call_method1("__format__", ("b",))?
            .extract()?;
        let bits_of = |c: char| if c == '1' { Bit::One } else { Bit::Zero };
        let digits: Vec<Bit> = digits.chars().rev().map(bits_of).collect();
        out.push((bits, LogicVec::from_bits(&digits).resize(width)));
    }
    Ok(out)
}
