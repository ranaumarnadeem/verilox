// SPDX-License-Identifier: Apache-2.0

/// A set of bits as ranges `(low, end)`: sorted, not empty, and with a gap
/// between any two.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Ranges(Vec<(u32, u32)>);

impl Ranges {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (u32, u32)> + '_ {
        self.0.iter().copied()
    }

    /// The parts of the ranges that are inside `low..end`.
    pub fn within(&self, low: u32, end: u32) -> impl Iterator<Item = (u32, u32)> + '_ {
        let first = self.0.partition_point(|r| r.1 <= low);
        self.0[first..]
            .iter()
            .take_while(move |r| r.0 < end)
            .map(move |r| (r.0.max(low), r.1.min(end)))
    }

    /// Whether every bit of `low..end` is in the set.
    pub fn contains(&self, low: u32, end: u32) -> bool {
        low >= end || self.within(low, end).next() == Some((low, end))
    }

    pub fn add(&mut self, low: u32, end: u32) {
        if low >= end {
            return;
        }
        // Most sets are built from the lowest bits up.
        match self.0.last_mut() {
            Some(last) if last.1 < low => return self.0.push((low, end)),
            Some(last) if last.0 <= low => {
                last.1 = last.1.max(end);
                return;
            }
            Some(_) => {}
            None => return self.0.push((low, end)),
        }
        let first = self.0.partition_point(|r| r.1 < low);
        let last = first + self.0[first..].partition_point(|r| r.0 <= end);
        let joined = self.0[first..last]
            .iter()
            .fold((low, end), |a, r| (a.0.min(r.0), a.1.max(r.1)));
        self.0.splice(first..last, [joined]);
    }

    /// The parts of `low..end` that are not in the set.
    pub fn missing(&self, low: u32, end: u32) -> Vec<(u32, u32)> {
        let mut out = Vec::new();
        let mut at = low;
        for (a, b) in self.within(low, end) {
            if at < a {
                out.push((at, a));
            }
            at = b;
        }
        if at < end {
            out.push((at, end));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::Ranges;

    #[test]
    fn matches_a_bit_set() {
        let mut seed = 1u32;
        let mut next = |n: u32| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (seed >> 16) % n
        };
        for _ in 0..300 {
            let mut bits = [false; 40];
            let mut set = Ranges::default();
            for _ in 0..next(8) {
                let (low, len) = (next(36), next(6));
                let end = (low + len).min(40);
                set.add(low, end);
                (low..end).for_each(|b| bits[b as usize] = true);
            }
            let (low, end) = (next(20), 20 + next(21));
            let has = |v: &[(u32, u32)], b: u32| v.iter().any(|r| r.0 <= b && b < r.1);
            let (inside, missing) = (
                set.within(low, end).collect::<Vec<_>>(),
                set.missing(low, end),
            );
            for b in 0..40 {
                let here = (low..end).contains(&b);
                assert_eq!(has(&inside, b), here && bits[b as usize]);
                assert_eq!(has(&missing, b), here && !bits[b as usize]);
            }
            assert_eq!(set.contains(low, end), missing.is_empty());
            let all: Vec<_> = set.iter().collect();
            assert!(all.iter().all(|r| r.0 < r.1));
            assert!(all.windows(2).all(|w| w[0].1 < w[1].0));
        }
    }
}
