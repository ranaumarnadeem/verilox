// SPDX-License-Identifier: Apache-2.0
use verilox_elab::{internal, Design, SignalId};

use crate::node::total_width;

/// Consecutive numbers for the signals of a design, in `SignalId` order.
#[derive(Clone, Debug, Default)]
pub(crate) struct Numbers {
    /// Number of each instance's first signal, then the number of signals.
    first: Vec<usize>,
    widths: Vec<u32>,
}

impl Numbers {
    pub fn new(design: &Design) -> Numbers {
        let mut first = vec![0];
        let mut widths = Vec::new();
        for (_, inst) in design.instances() {
            widths.extend(inst.signals.iter().map(|s| total_width(&s.ty).max(1)));
            first.push(widths.len());
        }
        Numbers { first, widths }
    }

    pub fn len(&self) -> usize {
        self.first.last().copied().unwrap_or(0)
    }

    pub fn get(&self, sig: SignalId) -> Option<usize> {
        let i = internal::position(sig.instance());
        let n = self.first.get(i)?.checked_add(sig.index())?;
        (n < *self.first.get(i + 1)?).then_some(n)
    }

    /// Number of bits of a signal, 1 for one without a value.
    pub fn width(&self, sig: SignalId) -> u32 {
        self.get(sig).map_or(0, |n| self.widths[n])
    }
}

/// A list of items for each of a range of numbers.
#[derive(Clone, Debug, Default)]
pub(crate) struct Lists {
    start: Vec<usize>,
    items: Vec<usize>,
}

impl Lists {
    /// Groups `(number, item)` pairs by number, keeping their order.
    pub fn new(numbers: usize, pairs: &[(usize, usize)]) -> Lists {
        let mut start = vec![0; numbers + 1];
        for &(n, _) in pairs {
            start[n + 1] += 1;
        }
        for n in 0..numbers {
            start[n + 1] += start[n];
        }
        let mut next = start.clone();
        let mut items = vec![0; pairs.len()];
        for &(n, item) in pairs {
            items[next[n]] = item;
            next[n] += 1;
        }
        Lists { start, items }
    }

    pub fn of(&self, n: usize) -> &[usize] {
        &self.items[self.start[n]..self.start[n + 1]]
    }
}
