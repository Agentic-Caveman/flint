//! Unix process ownership invariant. The implementation lives at the common
//! `process::run` choke point so no other runtime module can launch a process.

pub const OWNERSHIP_INVARIANT: &str =
    "every spawned child belongs to the Flint-owned process group";
