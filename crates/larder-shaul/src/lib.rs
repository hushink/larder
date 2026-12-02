//! shaul-backed download fetcher for larder.

pub use shaul;

use async_trait::async_trait;
use larder::{Error, FetchRequest, FetchedArtifact, Fetcher, ProgressSink, Result};
use shaul::{
    Config, DownloadEngine, DownloadEvent, EventKind, Link, TaskId, TaskOptions, TaskState,
};

/// Downloads artifacts through shaul's segmented download engine.
pub struct ShaulFetcher {
    engine: DownloadEngine,
    connections: usize,
}

impl ShaulFetcher {
    /// Builds a fetcher with its own shaul engine and task store.
    pub fn new(config: Config) -> Result<Self> {
        Self::with_connections(config, 1)
    }

    /// Builds a fetcher that uses up to `connections` parallel connections per task.
    pub fn with_connections(config: Config, connections: usize) -> Result<Self> {
        let (engine, _store) =
            shaul::default_engine(config).map_err(|error| Error::Fetch(error.to_string()))?;
        Ok(Self {
            engine,
            connections: connections.max(1),
        })
    }

    /// The number of parallel connections each task may use.
    pub fn connections(&self) -> usize {
        self.connections
    }
}

#[async_trait]
impl Fetcher for ShaulFetcher {
    async fn fetch(&self, request: FetchRequest<'_>) -> Result<FetchedArtifact> {
        let url = request
            .artifact
            .source
            .url
            .as_ref()
            .ok_or_else(|| Error::Fetch("artifact has no download URL".to_owned()))?;

        let destination = request.destination_dir.join(&request.artifact.id);
        std::fs::create_dir_all(&destination)?;

        let options = TaskOptions {
            connections: Some(self.connections),
            mirrors: request.artifact.source.mirrors.clone(),
            extract: Some(false),
            overwrite: true,
            ..TaskOptions::default()
        };

        let mut events = self.engine.subscribe();
        let link = Link::new(url.as_str()).map_err(|error| Error::Fetch(error.to_string()))?;
        let added = self
            .engine
            .add(link, destination.clone(), options)
            .await
            .map_err(|error| Error::Fetch(error.to_string()))?;
        let task_id = added.id;

        let mut run = Box::pin(self.engine.run_task(task_id));
        let mut finished = None;
        let mut events_open = true;

        let task = loop {
            tokio::select! {
                result = &mut run => finished = Some(result),
                event = events.recv(), if events_open => {
                    match event {
                        Ok(event) => forward_progress(event, task_id, request.progress),
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                            events_open = false;
                        }
                    }
                }
            }

            if let Some(result) = finished.take() {
                if events_open {
                    loop {
                        match events.try_recv() {
                            Ok(event) => forward_progress(event, task_id, request.progress),
                            Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => {
                                continue;
                            }
                            Err(_) => break,
                        }
                    }
                }
                break result.map_err(|error| Error::Fetch(error.to_string()))?;
            }
        };

        if task.state != TaskState::Completed {
            return Err(Error::Fetch(format!(
                "download finished in state {:?}",
                task.state
            )));
        }

        let mut selected = task.files.iter().filter(|file| file.selected);
        let file = selected
            .next()
            .ok_or_else(|| Error::Fetch("download produced no files".to_owned()))?;
        if selected.next().is_some() {
            return Err(Error::Fetch("download produced multiple files".to_owned()));
        }

        let path = task.destination.join(&file.path);
        if !path.starts_with(&task.destination) {
            return Err(Error::Fetch(
                "download path escapes the destination".to_owned(),
            ));
        }

        let size = std::fs::metadata(&path)
            .map_err(|error| {
                Error::Fetch(format!(
                    "downloaded file `{}` (destination `{}`, file path `{}`) is not readable: {error}",
                    path.display(),
                    task.destination.display(),
                    file.path
                ))
            })?
            .len();
        Ok(FetchedArtifact { path, size })
    }
}

fn forward_progress(event: DownloadEvent, task_id: TaskId, progress: &dyn ProgressSink) {
    if let EventKind::Progress {
        task_id: event_task,
        downloaded_bytes,
        total_bytes,
        ..
    } = event.kind
        && event_task == task_id
    {
        progress.report(downloaded_bytes, total_bytes);
    }
}
