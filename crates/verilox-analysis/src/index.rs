// SPDX-License-Identifier: Apache-2.0
use verilox_elab::{internal, Design, SignalId, Ty};

use crate::node::total_width;

/// Consecutive numbers for the signals of a design, in `SignalId` order.
#[derive(Clone, Debug, Default)]
pub(crate) struct Numbers {
    /// Number of each instance's first signal, then the number of signals.
    first: Vec<usize>,
    widths: Vec<u32>,
    words: Vec<u32>,
}

impl Numbers {
    pub fn new(design: &Design) -> Numbers {
        let mut first = vec![0];
        let (mut widths, mut words) = (Vec::new(), Vec::new());
        for (_, inst) in design.instances() {
            widths.extend(inst.signals.iter().map(|s| total_width(&s.ty).max(1)));
            words.extend(inst.signals.iter().map(|s| word_width(&s.ty)));
            first.push(widths.len());
        }
        Numbers {
            first,
            widths,
            words,
        }
    }

    pub fn len(&self) -> usize {
        self.first.last().copied().unwrap_or(0)
    }

    pub fn get(&self, sig: SignalId) -> Option<usize> {
        let i = internal::position(sig.instance());
        let n = self.first.get(i)?.checked_add(sig.index())?;
        (n < *self.first.get(i + 1)?).then_some(n)
    }

    /// Number of bits of the innermost elements of an array that a signal is,
    /// or all its bits.
    pub fn word(&self, sig: SignalId) -> u32 {
        self.get(sig).map_or(1, |n| self.words[n])
    }

    /// Number of bits of a signal, 1 for one without a value.
    pub fn width(&self, sig: SignalId) -> u32 {
        self.get(sig).map_or(0, |n| self.widths[n])
    }
}

fn word_width(ty: &Ty) -> u32 {
    let innermost = ty.packed.last();
    let size = innermost.map_or(1, |&(l, r)| l.abs_diff(r).saturating_add(1));
    let size = u32::try_from(size).unwrap_or(u32::MAX);
    match size.saturating_mul(ty.elem_width) {
        0 | 1 => total_width(ty).max(1),
        word => word,
    }
}

/// A list of items for each of a range of numbers.
#[derive(Clone, Debug, Default)]
pub(crate) struct Lists {
    start: Vec<u32>,
    items: Vec<u32>,
}

impl Lists {
    /// Groups `(number, item)` pairs by number, keeping their order.
    pub fn new(numbers: usize, pairs: &[(u32, u32)]) -> Lists {
        let mut start = vec![0; numbers + 1];
        for &(n, _) in pairs {
            start[n as usize + 1] += 1;
        }
        for n in 0..numbers {
            start[n + 1] += start[n];
        }
        let mut next = start.clone();
        let mut items = vec![0; pairs.len()];
        for &(n, item) in pairs {
            let next = &mut next[n as usize];
            items[*next as usize] = item;
            *next += 1;
        }
        Lists { start, items }
    }

    pub fn of(&self, n: usize) -> &[u32] {
        &self.items[self.start[n] as usize..self.start[n + 1] as usize]
    }
}
