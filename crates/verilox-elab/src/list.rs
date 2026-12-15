// SPDX-License-Identifier: Apache-2.0
use std::fmt;
use std::ops::Deref;
use std::slice::Iter;
use std::sync::Arc;

/// A read-only list, used as a slice. Equal instances share one, so cloning
/// it is cheap.
#[derive(PartialEq)]
pub struct List<T>(Arc<Vec<T>>);

impl<T: Clone> List<T> {
    pub(crate) fn push(&mut self, item: T) {
        Arc::make_mut(&mut self.0).push(item);
    }

    pub(crate) fn get_mut(&mut self, index: usize) -> Option<&mut T> {
        Arc::make_mut(&mut self.0).get_mut(index)
    }
}

impl<T> Clone for List<T> {
    fn clone(&self) -> List<T> {
        List(Arc::clone(&self.0))
    }
}

impl<T> Default for List<T> {
    fn default() -> List<T> {
        List(Arc::default())
    }
}

impl<T: fmt::Debug> fmt::Debug for List<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl<T> Deref for List<T> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        &self.0
    }
}

impl<'a, T> IntoIterator for &'a List<T> {
    type Item = &'a T;
    type IntoIter = Iter<'a, T>;

    fn into_iter(self) -> Iter<'a, T> {
        self.iter()
    }
}
