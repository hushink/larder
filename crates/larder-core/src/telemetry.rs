//! Replaceable logging and observation seams.
//!
//! The engine never binds a global logger or tracing subscriber. Hosts inject
//! a [`Logger`] and/or [`Observer`] through
//! [`SessionBuilder`](crate::SessionBuilder); both default to a no-op, so the
//! library stays silent unless the host opts in.

use std::time::Duration;

/// Diagnostic log levels, independent of any logging framework.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
}

/// A structured log record.
///
/// Messages never contain file contents or secret material.
#[non_exhaustive]
#[derive(Debug, Clone, Copy)]
pub struct LogRecord<'a> {
    pub level: LogLevel,
    /// A stable component name such as `larder::engine`.
    pub target: &'a str,
    pub message: &'a str,
    pub software_id: Option<&'a str>,
    pub install_id: Option<&'a str>,
    pub artifact_id: Option<&'a str>,
}

/// Receives diagnostic logs. Implementations must not block.
pub trait Logger: Send + Sync {
    fn log(&self, record: LogRecord<'_>);
}

/// The default logger: discards everything.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoopLogger;

impl Logger for NoopLogger {
    fn log(&self, _record: LogRecord<'_>) {}
}

/// The phase of an observed operation.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObservationPhase {
    Started,
    Finished,
    Failed,
}

/// One structured observation for tracing or metrics.
///
/// Observations are spans, not UI events: use [`EventSink`](crate::EventSink)
/// for progress shown to users.
#[non_exhaustive]
#[derive(Debug, Clone, Copy)]
pub struct Observation<'a> {
    /// A stable operation name such as `install`, `fetch`, or `verify`.
    pub name: &'a str,
    pub phase: ObservationPhase,
    pub software_id: &'a str,
    pub install_id: Option<&'a str>,
    pub artifact_id: Option<&'a str>,
    /// How long the operation took, for finished or failed observations.
    pub elapsed: Option<Duration>,
    /// The error summary, for failed observations.
    pub error: Option<&'a str>,
}

/// Receives observations. Implementations must not block.
pub trait Observer: Send + Sync {
    fn observe(&self, observation: Observation<'_>);
}

/// The default observer: discards everything.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoopObserver;

impl Observer for NoopObserver {
    fn observe(&self, _observation: Observation<'_>) {}
}

#[cfg(feature = "tracing")]
use std::sync::Arc;

/// A [`Logger`] that forwards records to `tracing`.
///
/// The library never installs a global subscriber; the host decides how tracing
/// events are collected.
#[cfg(feature = "tracing")]
#[derive(Debug, Clone, Copy, Default)]
pub struct TracingLogger;

#[cfg(feature = "tracing")]
impl Logger for TracingLogger {
    fn log(&self, record: LogRecord<'_>) {
        macro_rules! emit {
            ($level:expr) => {
                tracing::event!(
                    target: "larder",
                    $level,
                    component = record.target,
                    message = record.message,
                    software_id = ?record.software_id,
                    install_id = ?record.install_id,
                    artifact_id = ?record.artifact_id,
                )
            };
        }

        match record.level {
            LogLevel::Trace => emit!(tracing::Level::TRACE),
            LogLevel::Debug => emit!(tracing::Level::DEBUG),
            LogLevel::Info => emit!(tracing::Level::INFO),
            LogLevel::Warn => emit!(tracing::Level::WARN),
            LogLevel::Error => emit!(tracing::Level::ERROR),
        }
    }
}

/// An [`Observer`] that forwards observations to `tracing` as debug events.
#[cfg(feature = "tracing")]
#[derive(Debug, Clone, Copy, Default)]
pub struct TracingObserver;

#[cfg(feature = "tracing")]
impl Observer for TracingObserver {
    fn observe(&self, observation: Observation<'_>) {
        tracing::event!(
            target: "larder.observe",
            tracing::Level::DEBUG,
            name = observation.name,
            phase = ?observation.phase,
            software_id = ?observation.software_id,
            install_id = ?observation.install_id,
            artifact_id = ?observation.artifact_id,
            elapsed_ms = observation
                .elapsed
                .map(|elapsed| elapsed.as_millis() as u64)
                .unwrap_or(0),
            error = ?observation.error,
        );
    }
}

/// Installs [`TracingLogger`] when the `tracing` feature is enabled.
#[cfg(feature = "tracing")]
pub(crate) fn default_logger() -> Option<Arc<dyn Logger>> {
    Some(Arc::new(TracingLogger))
}

#[cfg(not(feature = "tracing"))]
pub(crate) fn default_logger() -> Option<std::sync::Arc<dyn Logger>> {
    None
}

/// Installs [`TracingObserver`] when the `tracing` feature is enabled.
#[cfg(feature = "tracing")]
pub(crate) fn default_observer() -> Option<Arc<dyn Observer>> {
    Some(Arc::new(TracingObserver))
}

#[cfg(not(feature = "tracing"))]
pub(crate) fn default_observer() -> Option<std::sync::Arc<dyn Observer>> {
    None
}
