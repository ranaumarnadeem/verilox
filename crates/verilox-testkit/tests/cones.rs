// SPDX-License-Identifier: Apache-2.0
//! Properties of bit ranges, cones and paths on every fixture that
//! elaborates.

use std::collections::BTreeSet;

use verilox_analysis::{analyze, Dataflow, DriverKind, Origin, SignalBits};
use verilox_elab::Design;
use verilox_testkit::invariants::for_each_active;
use verilox_testkit::pipeline::elaborate_fixture;
use verilox_testkit::Stage;

fn check(property: impl Fn(&Design, &Dataflow) -> Result<(), String> + Sync) {
    for stage in [Stage::Elab, Stage::Dataflow, Stage::Codegen] {
        let problems = for_each_active(stage, |fx| {
            let design = elaborate_fixture(fx).design;
            let df = analyze(&design);
            property(&design, &df).map_err(|e| format!("{}: {e}", fx.path.display()))
        });
        assert!(problems.is_empty(), "\n{}", problems.join("\n"));
    }
}

fn driven(df: &Dataflow) -> impl Iterator<Item = SignalBits> + '_ {
    let drivers = df.drivers.iter().filter(|d| d.width > 0);
    drivers.map(|d| SignalBits::new(d.signal, d.lsb, d.width))
}

/// Whether two signals of the design have the path that `text` starts with.
fn ambiguous(design: &Design, text: &str) -> bool {
    let paths = design.instances().flat_map(|(_, inst)| {
        let signals = inst.signals.iter();
        signals.map(move |s| format!("{}.{}", inst.path, s.name))
    });
    paths.filter(|p| text.starts_with(p.as_str())).count() > 1
}

/// The registers of another clock in the fan-in of a register are what its
/// crossings come from.
#[test]
fn crossings_are_what_cones_say() {
    type Names = BTreeSet<String>;
    let clocks = |design: &Design, bits: &[SignalBits]| -> Names {
        bits.iter().map(|b| b.name(design)).collect()
    };
    check(|design, df| {
        let domains = df.clock_domains(&[]);
        let mut registers = Vec::new();
        for domain in &domains {
            for r in &domain.registers {
                let d = &df.drivers[df.registers[*r].driver];
                let bits = SignalBits::new(d.signal, d.lsb, d.width);
                registers.push((bits, clocks(design, &domain.clocks)));
            }
        }
        let overlap = |a: &SignalBits, b: &SignalBits| {
            a.signal == b.signal && a.lsb < b.lsb + b.width && b.lsb < a.lsb + a.width
        };
        let mut expected: BTreeSet<(SignalBits, Names, SignalBits)> = BTreeSet::new();
        for (to, clock) in &registers {
            for end in df.fan_in_bits(*to, &BTreeSet::new()).bits {
                let from = registers.iter().filter(|(r, _)| overlap(r, &end));
                let other = from.filter(|(_, c)| c != clock);
                expected.extend(other.map(|(r, c)| (*r, c.clone(), *to)));
            }
        }
        let mut found = BTreeSet::new();
        for c in df.clock_crossings(design, &[]) {
            let from_clocks = clocks(design, &c.from_clocks);
            for (from, _) in registers.iter().filter(|r| r.1 == from_clocks) {
                if c.from.iter().any(|b| overlap(b, from)) {
                    let to = registers.iter().map(|r| r.0);
                    let to = to.filter(|r| c.to.iter().any(|b| overlap(b, r)));
                    found.extend(to.map(|to| (*from, from_clocks.clone(), to)));
                }
            }
        }
        match found == expected {
            true => Ok(()),
            false => Err(format!("crossings {found:?}, cones {expected:?}")),
        }
    });
}

#[test]
fn names_of_bits_lead_back() {
    check(|design, df| {
        for bits in driven(df) {
            let name = bits.name(design);
            let found = SignalBits::find(design, &name);
            if found.map(|b| b.name(design)).as_ref() != Some(&name) && !ambiguous(design, &name) {
                return Err(format!("'{name}' of {bits:?} is {found:?}"));
            }
            let whole = found.is_some_and(|b| b.lsb == bits.lsb && b.width == bits.width);
            if !whole && !ambiguous(design, &name) {
                return Err(format!("'{name}' of {bits:?} is {found:?}"));
            }
        }
        Ok(())
    });
}

#[test]
fn cones_paths_and_drivers_agree() {
    check(|design, df| {
        let none = BTreeSet::new();
        for to in driven(df) {
            for end in df.fan_in_bits(to, &none).bits {
                let names = || format!("{} from {}", to.name(design), end.name(design));
                let Some(path) = df.path(end, to, false) else {
                    return Err(format!("no path to {}", names()));
                };
                let ends = path.first().zip(path.last());
                let (Some((first, last)), true) = (ends, path.len() <= df.drivers.len()) else {
                    return Err(format!("empty path to {}", names()));
                };
                let reads = |d: usize| df.readers_of_bits(end).any(|r| *r == df.drivers[d]);
                let drives = |d: usize| df.drivers_of_bits(to).any(|r| *r == df.drivers[d]);
                if !reads(first.driver) || !drives(last.driver) {
                    return Err(format!("wrong ends of the path to {}", names()));
                }
                let input = df
                    .drivers_of(end.signal)
                    .all(|d| d.origin == Origin::External);
                let state = df
                    .drivers_of(to.signal)
                    .all(|d| d.kind == DriverKind::Register);
                let reached = df.fan_out_bits(design, end, &none);
                if input && state && !reached.iter().any(|b| b.signal == to.signal) {
                    return Err(format!("fan-out misses {}", names()));
                }
            }
        }
        Ok(())
    });
}
