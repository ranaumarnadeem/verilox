// SPDX-License-Identifier: Apache-2.0
//! Dataflow of an elaborated design: drivers and loads per signal,
//! registers, latches, memories and state machines, cones, and dataflow
//! lint

mod clock;
mod cone;
mod dataflow;
mod domains;
mod dump;
mod exec;
mod follow;
mod fsm;
mod given;
mod graph;
mod index;
mod lint;
mod node;
mod ranges;
mod select;
mod stored;
mod testing;

pub use clock::Clock;
pub use cone::{BitCone, PathStep};
pub use dataflow::{
    analyze, process_drivers, Dataflow, Driver, DriverKind, FanIn, Latch, Memory, Origin, ReadPort,
    Register, Reset, WritePort,
};
pub use domains::{ClockDomain, Crossing, CrossingKind, Protection};
pub use dump::to_text;
pub use fsm::{fsm_dot, fsm_text, state_machines, StateMachine, Transition};
pub use graph::{to_dot, to_json};
pub use node::{signal_name, Node, NodeRef};
pub use select::SignalBits;
pub use testing::{ScanChain, TestIssue, TestIssueKind};

/// Items that sibling crates use. Not part of the API.
#[doc(hidden)]
pub mod internal {
    pub use crate::dump::write_text;
    pub use crate::node::{is_operator, is_replication, node_text, total_width};
    pub use crate::select::find_bits;
}
