//! Job event emission and download-progress coalescing.

use super::*;

pub(super) struct EventEmitter<'a> {
    pub(super) sink: Option<&'a dyn EventSink>,
    pub(super) clock: &'a dyn Clock,
    pub(super) software_id: String,
    pub(super) install_id: Option<String>,
    pub(super) seq: Arc<AtomicU64>,
}

impl EventEmitter<'_> {
    pub(super) fn current_seq(&self) -> u64 {
        self.seq.load(Ordering::Relaxed)
    }

    pub(super) fn emit(&mut self, phase: Phase, artifact_id: Option<&str>) {
        let timestamp = self.clock.now();
        self.emit_with_at(
            phase,
            EventSeverity::Info,
            artifact_id,
            None,
            None,
            None,
            timestamp,
        );
    }

    pub(super) fn emit_warning(
        &mut self,
        artifact_id: Option<&str>,
        message: &str,
        code: Option<&'static str>,
    ) {
        let timestamp = self.clock.now();
        self.emit_with_at(
            Phase::Warning,
            EventSeverity::Warning,
            artifact_id,
            code,
            Some(message.to_owned()),
            None,
            timestamp,
        );
    }

    pub(super) fn emit_progress(
        &mut self,
        artifact_id: Option<&str>,
        progress: Progress,
        timestamp: SystemTime,
    ) {
        self.emit_with_at(
            Phase::Fetching,
            EventSeverity::Info,
            artifact_id,
            None,
            None,
            Some(progress),
            timestamp,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_with_at(
        &mut self,
        phase: Phase,
        severity: EventSeverity,
        artifact_id: Option<&str>,
        code: Option<&'static str>,
        message: Option<String>,
        progress: Option<Progress>,
        timestamp: SystemTime,
    ) {
        if let Some(sink) = self.sink {
            let seq = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
            sink.emit(Event {
                seq,
                timestamp,
                phase,
                severity,
                software_id: self.software_id.clone(),
                install_id: self.install_id.clone(),
                artifact_id: artifact_id.map(str::to_owned),
                code,
                message,
                progress,
            });
        }
    }
}

pub(super) struct ProgressUpdate {
    pub(super) progress: Progress,
    pub(super) at: SystemTime,
}

pub(super) struct ChannelProgressSink {
    pub(super) tx: tokio::sync::mpsc::UnboundedSender<ProgressUpdate>,
    pub(super) clock: Arc<dyn Clock>,
}

impl ProgressSink for ChannelProgressSink {
    fn report(&self, downloaded_bytes: u64, total_bytes: Option<u64>) {
        let _ = self.tx.send(ProgressUpdate {
            progress: Progress {
                downloaded_bytes,
                total_bytes,
            },
            at: self.clock.now(),
        });
    }
}

pub(super) struct ProgressCoalescer {
    last_emit: Option<SystemTime>,
    last_percent: u64,
}

impl ProgressCoalescer {
    pub(super) fn new() -> Self {
        Self {
            last_emit: None,
            last_percent: 0,
        }
    }

    pub(super) fn accept(&mut self, update: &ProgressUpdate) -> bool {
        let progress = &update.progress;
        let percent = progress.total_bytes.map(|total| {
            progress
                .downloaded_bytes
                .saturating_mul(100)
                .checked_div(total)
                .unwrap_or(100)
        });
        let elapsed = self
            .last_emit
            .map(|last| update.at.duration_since(last).unwrap_or_default())
            .unwrap_or(Duration::MAX);
        let percent_due = percent
            .map(|value| value > self.last_percent)
            .unwrap_or(false);
        let final_update = progress.total_bytes == Some(progress.downloaded_bytes);

        if elapsed >= Duration::from_millis(100) || percent_due || final_update {
            self.last_emit = Some(update.at);
            if let Some(value) = percent {
                self.last_percent = value;
            }
            true
        } else {
            false
        }
    }
}
