//! Unix process-group lifecycle. The direct child must remain unreaped until
//! this guard has completed cleanup. Its unreaped PID pins the group identity.
//! A signal result alone is not evidence that every group member has exited.

use std::io;
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(10);
const VERIFY_LIMIT: Duration = Duration::from_secs(5);

pub(crate) struct OwnedGroup {
    pid: libc::pid_t,
    armed: bool,
}

impl OwnedGroup {
    pub(crate) fn new(pid: u32) -> io::Result<Self> {
        let pid = libc::pid_t::try_from(pid)
            .ok()
            .filter(|pid| *pid > 1)
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "invalid owned child PID")
            })?;
        Ok(Self { pid, armed: true })
    }

    /// Observe the direct child without consuming its wait status or releasing
    /// its PID. Only the owner may subsequently reap the child.
    pub(crate) fn root_exited(&self) -> io::Result<bool> {
        if !self.armed {
            return Ok(true);
        }
        loop {
            // Ownership invariant: waitid is restricted to our direct child;
            // WNOWAIT preserves the child's identity even after its exit.
            let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
            // Ownership invariant: info is a writable output buffer for this call.
            let result = unsafe {
                libc::waitid(
                    libc::P_PID,
                    self.pid as libc::id_t,
                    &mut info,
                    libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
                )
            };
            if result == 0 {
                // Ownership invariant: waitid succeeded and initialized info.
                let observed = unsafe { info.si_pid() };
                if observed == 0 || observed == self.pid {
                    return Ok(observed == self.pid);
                }
                return Err(io::Error::other("unexpected child wait identity"));
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
    }

    fn terminal(&mut self) -> io::Result<bool> {
        if !self.armed {
            return Ok(true);
        }
        if self.root_exited()? && group_has_no_live_members(self.pid)? {
            self.armed = false;
            return Ok(true);
        }
        Ok(false)
    }

    fn signal(&self, signal: libc::c_int) -> io::Result<()> {
        if !self.armed {
            return Ok(());
        }
        // Revalidate the unreaped direct-child anchor before every signal.
        // In particular, ECHILD never authorizes signalling a numeric group.
        self.root_exited()?;
        // Ownership invariant: only the dedicated group of our unreaped child
        // is signalled; the group's ID cannot have been recycled.
        if unsafe { libc::kill(-self.pid, signal) } == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    fn observe_until(&mut self, deadline: Instant) -> io::Result<bool> {
        loop {
            let observation = self.terminal();
            match observation {
                Ok(true) => return Ok(true),
                result if Instant::now() >= deadline => return result,
                _ => std::thread::sleep(POLL),
            }
        }
    }

    /// Graceful termination (when requested), escalation, and bounded OS
    /// verification. ESRCH/EPERM are never taken as proof of cleanup alone.
    pub(crate) fn terminate(&mut self, grace: Duration) -> io::Result<()> {
        if self.terminal().unwrap_or(false) {
            return Ok(());
        }
        if !grace.is_zero() {
            let _term = self.signal(libc::SIGTERM);
            if self.observe_until(Instant::now() + grace).unwrap_or(false) {
                return Ok(());
            }
        }
        let signal = self.signal(libc::SIGKILL);
        match self.observe_until(Instant::now() + VERIFY_LIMIT) {
            Ok(true) => Ok(()),
            proof => {
                // Preserve actual OS permission/ownership errors. A successful
                // signal followed by inconclusive proof also remains a failure.
                signal?;
                proof?;
                Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "owned process group still has live members after termination",
                ))
            }
        }
    }
}

impl Drop for OwnedGroup {
    fn drop(&mut self) {
        if self.armed && !self.terminal().unwrap_or(false) {
            // Emergency best effort only. Never signal after a verified
            // terminal state or after the direct-child anchor has been lost.
            let _ = self.signal(libc::SIGKILL);
        }
    }
}

#[cfg(target_os = "linux")]
fn group_has_no_live_members(group: libc::pid_t) -> io::Result<bool> {
    // A restricted procfs view cannot establish absence of all live members.
    let mounts = std::fs::read_to_string("/proc/self/mountinfo")?;
    let visible = mounts.lines().any(|line| {
        let Some((left, right)) = line.split_once(" - ") else {
            return false;
        };
        left.split_whitespace().nth(4) == Some("/proc")
            && right.split_whitespace().next() == Some("proc")
            && !right
                .split_whitespace()
                .nth(2)
                .unwrap_or("")
                .split(',')
                .any(|option| {
                    option.starts_with("hidepid=")
                        && option != "hidepid=0"
                        && option != "hidepid=off"
                })
    });
    if !visible
        || std::fs::read_link("/proc/self")?.to_string_lossy() != std::process::id().to_string()
    {
        return Err(io::Error::other(
            "cannot verify an unrestricted local procfs view",
        ));
    }
    // The direct child is still unreaped. Require two complete observations;
    // missing or malformed status for a still-present member is not proof.
    for _ in 0..2 {
        let mut root_seen = false;
        for entry in std::fs::read_dir("/proc")? {
            let entry = entry?;
            let Ok(pid) = entry.file_name().to_string_lossy().parse::<libc::pid_t>() else {
                continue;
            };
            let stat = match std::fs::read(entry.path().join("stat")) {
                Ok(stat) => stat,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            let close = stat
                .iter()
                .rposition(|byte| *byte == b')')
                .ok_or_else(|| io::Error::other("malformed process status"))?;
            let fields = std::str::from_utf8(&stat[close + 1..]).map_err(io::Error::other)?;
            let mut fields = fields.split_whitespace();
            let state = fields
                .next()
                .ok_or_else(|| io::Error::other("missing process state"))?;
            let _parent = fields.next();
            let pgrp = fields
                .next()
                .and_then(|value| value.parse::<libc::pid_t>().ok())
                .ok_or_else(|| io::Error::other("missing process group"))?;
            if pid == group {
                root_seen = true;
            }
            if pgrp == group && !matches!(state, "Z" | "X" | "x") {
                return Ok(false);
            }
        }
        if !root_seen {
            return Err(io::Error::other(
                "owned child absent from process status view",
            ));
        }
    }
    Ok(true)
}

#[cfg(target_os = "macos")]
fn group_members(group: libc::pid_t) -> io::Result<Vec<libc::pid_t>> {
    // Ownership invariant: these are read-only libproc queries for the owned group;
    // reset errno because libproc can return zero for either an empty list or an error.
    let count = unsafe {
        *libc::__error() = 0;
        libc::proc_listpgrppids(group, std::ptr::null_mut(), 0)
    };
    if count <= 0 {
        return Err(io::Error::last_os_error());
    }
    let capacity = (count as usize)
        .checked_add(64)
        .filter(|count| *count <= 1_000_000)
        .ok_or_else(|| io::Error::other("process group snapshot too large"))?;
    let mut members = vec![0 as libc::pid_t; capacity];
    let bytes = (capacity * std::mem::size_of::<libc::pid_t>()) as libc::c_int;
    // Ownership invariant: the buffer is writable for exactly bytes bytes.
    let count = unsafe {
        *libc::__error() = 0;
        libc::proc_listpgrppids(group, members.as_mut_ptr().cast(), bytes)
    };
    if count < 0 || (count == 0 && io::Error::last_os_error().raw_os_error() != Some(0)) {
        return Err(io::Error::last_os_error());
    }
    if count as usize >= capacity {
        return Err(io::Error::other("incomplete process group snapshot"));
    }
    members.truncate(count as usize);
    members.sort_unstable();
    Ok(members)
}

#[cfg(target_os = "macos")]
fn group_has_no_live_members(group: libc::pid_t) -> io::Result<bool> {
    let members = group_members(group)?;
    for &pid in &members {
        // waitid has already proved the unreaped direct child is terminal.
        if pid == group {
            continue;
        }
        if pid <= 1 {
            return Err(io::Error::other("invalid process group member"));
        }
        // Ownership invariant: this only reads kernel metadata for a listed group member.
        let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let bytes = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
        // Ownership invariant: the output buffer has the exact requested size;
        // a nonzero argument asks libproc to include zombie processes.
        let read = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDTBSDINFO,
                1,
                (&mut info as *mut libc::proc_bsdinfo).cast(),
                bytes,
            )
        };
        if read != bytes || info.pbi_pid != pid as u32 || info.pbi_pgid != group as u32 {
            return Err(io::Error::other(
                "process group member identity/status unavailable",
            ));
        }
        if info.pbi_status != libc::SZOMB {
            return Ok(false);
        }
    }
    // No new group member may appear between the two observations.
    Ok(group_members(group)?
        .iter()
        .all(|pid| members.binary_search(pid).is_ok()))
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn group_has_no_live_members(_group: libc::pid_t) -> io::Result<bool> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "process group verification is unavailable on this platform",
    ))
}
