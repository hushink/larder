//! Test fakes for larder.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use larder::{
    ApprovalBroker, ApprovalDecision, ApprovalRequest, Conflict, ConflictDecision,
    ConflictResolver, Event, EventSink, FetchRequest, FetchedArtifact, Fetcher, InstallCtx,
    InstalledArtifact, Installer, Phase, Result,
};

/// A fetcher that writes fixed bytes and records how often it ran.
#[derive(Debug, Default)]
pub struct FakeFetcher {
    bytes: Vec<u8>,
    calls: AtomicUsize,
}

impl FakeFetcher {
    pub fn new(bytes: impl Into<Vec<u8>>) -> Self {
        Self {
            bytes: bytes.into(),
            calls: AtomicUsize::new(0),
        }
    }

    pub fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl Fetcher for FakeFetcher {
    async fn fetch(&self, request: FetchRequest<'_>) -> Result<FetchedArtifact> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        std::fs::create_dir_all(request.destination_dir)?;
        let path = request
            .destination_dir
            .join(format!("{}.bin", request.artifact.id));
        std::fs::write(&path, &self.bytes)?;
        Ok(FetchedArtifact {
            path,
            size: self.bytes.len() as u64,
        })
    }
}

/// An event sink that keeps every emitted event.
#[derive(Debug, Default)]
pub struct RecordingSink {
    events: Mutex<Vec<Event>>,
}

impl RecordingSink {
    pub fn events(&self) -> Vec<Event> {
        self.events.lock().expect("events lock").clone()
    }

    pub fn phases(&self) -> Vec<Phase> {
        self.events().into_iter().map(|event| event.phase).collect()
    }
}

impl EventSink for RecordingSink {
    fn emit(&self, event: Event) {
        self.events.lock().expect("events lock").push(event);
    }
}

/// An approval broker that returns pre-scripted decisions.
pub struct ScriptedApproval {
    decisions: Mutex<VecDeque<ApprovalDecision>>,
    requests: Mutex<Vec<ApprovalRequest>>,
}

impl ScriptedApproval {
    pub fn new(decisions: impl IntoIterator<Item = ApprovalDecision>) -> Self {
        Self {
            decisions: Mutex::new(decisions.into_iter().collect()),
            requests: Mutex::new(Vec::new()),
        }
    }

    pub fn requests(&self) -> Vec<ApprovalRequest> {
        self.requests.lock().expect("requests lock").clone()
    }
}

#[async_trait]
impl ApprovalBroker for ScriptedApproval {
    async fn request(&self, request: ApprovalRequest) -> ApprovalDecision {
        self.requests.lock().expect("requests lock").push(request);
        self.decisions
            .lock()
            .expect("decisions lock")
            .pop_front()
            .unwrap_or(ApprovalDecision::Reject)
    }
}

/// An installer that records artifact ids and returns no files.
pub struct RecordingInstaller {
    kind: &'static str,
    installed: Mutex<Vec<String>>,
}

impl RecordingInstaller {
    pub fn new(kind: &'static str) -> Self {
        Self {
            kind,
            installed: Mutex::new(Vec::new()),
        }
    }

    pub fn installed(&self) -> Vec<String> {
        self.installed.lock().expect("installed lock").clone()
    }
}

#[async_trait]
impl Installer for RecordingInstaller {
    fn kind(&self) -> &'static str {
        self.kind
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact> {
        self.installed
            .lock()
            .expect("installed lock")
            .push(ctx.artifact.id.clone());
        Ok(InstalledArtifact {
            artifact_id: ctx.artifact.id.clone(),
            files: Vec::new(),
            directories: Vec::new(),
        })
    }
}

/// A conflict resolver that records conflicts and returns one decision.
pub struct FixedConflictResolver {
    decision: ConflictDecision,
    conflicts: Mutex<Vec<Conflict>>,
}

impl FixedConflictResolver {
    pub fn new(decision: ConflictDecision) -> Self {
        Self {
            decision,
            conflicts: Mutex::new(Vec::new()),
        }
    }

    pub fn conflicts(&self) -> Vec<Conflict> {
        self.conflicts.lock().expect("conflicts lock").clone()
    }
}

#[async_trait]
impl ConflictResolver for FixedConflictResolver {
    async fn resolve(&self, conflict: Conflict) -> ConflictDecision {
        self.conflicts
            .lock()
            .expect("conflicts lock")
            .push(conflict);
        self.decision
    }
}
