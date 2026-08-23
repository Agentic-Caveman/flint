//! Windows process ownership invariant. The kill-on-close Job Object lives in
//! `windows_job.rs`; every spawned child is assigned to it at `spawn_owned`,
//! the single launch choke point in the common supervisor.

pub const OWNERSHIP_INVARIANT: &str =
    "every spawned child belongs to the Flint-owned kill-on-close Job Object";
