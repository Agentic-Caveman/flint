//! Enabled-project filesystem watcher translated into the shared V2 mutation broker.

use crate::mutation::MutationBroker;
use flint_core::{MutationKind, MutationPath, MutationSourceClass, WorkspaceMutationEventV2};
use notify::event::{ModifyKind, RenameMode};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use tokio::sync::mpsc;

const WATCHER_BUFFER: usize = 64;

pub struct RuntimeSymbolWatcher {
    _watcher: RecommendedWatcher,
    events: mpsc::Receiver<notify::Result<Event>>,
    overflow: Arc<AtomicBool>,
    root: PathBuf,
    broker: Arc<MutationBroker>,
    operation: AtomicU64,
}

impl RuntimeSymbolWatcher {
    /// Starts the watcher. Callers invoke this only after authoritative
    /// enablement; constructing an ordinary/disabled runtime owns no watcher.
    pub fn start(lease: &crate::project::ProjectLease) -> Result<Self, notify::Error> {
        Self::start_parts(lease.identity(), lease.canonical_root(), lease.broker_arc())
    }

    pub(crate) fn start_parts(
        _project: &flint_core::CanonicalProjectIdentity,
        root: &Path,
        broker: Arc<MutationBroker>,
    ) -> Result<Self, notify::Error> {
        let (sender, events) = mpsc::channel(WATCHER_BUFFER);
        let overflow = Arc::new(AtomicBool::new(false));
        let callback_overflow = Arc::clone(&overflow);
        let mut watcher = notify::recommended_watcher(move |event| {
            if sender.try_send(event).is_err() {
                callback_overflow.store(true, Ordering::Release);
            }
        })?;
        watcher.watch(root, RecursiveMode::Recursive)?;
        Ok(Self {
            _watcher: watcher,
            events,
            overflow,
            root: root.to_path_buf(),
            broker,
            operation: AtomicU64::new(0),
        })
    }

    pub async fn next_event(&mut self) -> Option<WorkspaceMutationEventV2> {
        loop {
            if self.overflow.swap(false, Ordering::AcqRel) {
                return Some(self.publish(Vec::new(), false));
            }
            match self.events.recv().await? {
                Ok(event) => match translate(&self.root, event) {
                    Ok(paths) if !paths.is_empty() => return Some(self.publish(paths, true)),
                    Ok(_) => continue,
                    Err(()) => return Some(self.publish(Vec::new(), false)),
                },
                Err(_) => return Some(self.publish(Vec::new(), false)),
            }
        }
    }

    /// Explicitly translate a host-observed watcher gap (including platform
    /// overflow signals not represented as a normal notify event).
    pub fn coverage_lost(&self) -> WorkspaceMutationEventV2 {
        self.publish(Vec::new(), false)
    }

    fn publish(&self, paths: Vec<MutationPath>, complete: bool) -> WorkspaceMutationEventV2 {
        let operation = self.operation.fetch_add(1, Ordering::AcqRel) + 1;
        self.broker.publish(
            MutationSourceClass::Watcher,
            &format!("symbol-watcher-{operation}-"),
            if complete {
                paths
            } else {
                vec![MutationPath {
                    path: PathBuf::new(),
                    kind: MutationKind::CoverageLost,
                    before: None,
                    after: None,
                    renamed_from: None,
                }]
            },
            None,
            complete,
        )
    }
}

fn translate(root: &Path, event: Event) -> Result<Vec<MutationPath>, ()> {
    if matches!(event.kind, EventKind::Modify(ModifyKind::Name(RenameMode::Both)))
        && event.paths.len() == 2
    {
        return Ok(vec![MutationPath {
            path: relative(root, &event.paths[1])?,
            kind: MutationKind::Renamed,
            before: None,
            after: None,
            renamed_from: Some(relative(root, &event.paths[0])?),
        }]);
    }
    let kind = match event.kind {
        EventKind::Create(_) => MutationKind::Created,
        EventKind::Remove(_) => MutationKind::Removed,
        EventKind::Modify(_) => MutationKind::Modified,
        EventKind::Access(_) => return Ok(Vec::new()),
        EventKind::Other | EventKind::Any => return Err(()),
    };
    let mut paths = event
        .paths
        .iter()
        .map(|path| {
            Ok(MutationPath {
                path: relative(root, path)?,
                kind,
                before: None,
                after: None,
                renamed_from: None,
            })
        })
        .collect::<Result<Vec<_>, ()>>()?;
    paths.sort_by(|left, right| left.path.cmp(&right.path));
    paths.dedup_by(|left, right| left.path == right.path && left.kind == right.kind);
    Ok(paths)
}

fn relative(root: &Path, path: &Path) -> Result<PathBuf, ()> {
    let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    canonical
        .strip_prefix(root)
        .map(Path::to_path_buf)
        .or_else(|_| {
            crate::process::host_execution_form(&canonical)
                .strip_prefix(crate::process::host_execution_form(root))
                .map(Path::to_path_buf)
        })
        .map_err(|_| ())
}
