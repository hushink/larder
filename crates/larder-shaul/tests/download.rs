use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use larder::{FetchRequest, Fetcher, Manifest, ProgressSink};
use larder_shaul::ShaulFetcher;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const HELLO_SHA256: &str = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";

async fn serve(body: &[u8]) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let address = listener.local_addr().expect("address");
    let body = body.to_vec();

    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let body = body.clone();

            tokio::spawn(async move {
                let mut buffer = vec![0_u8; 4096];
                let _ = socket.read(&mut buffer).await;

                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nAccept-Ranges: none\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = socket.write_all(header.as_bytes()).await;
                let _ = socket.write_all(&body).await;
                let _ = socket.shutdown().await;
            });
        }
    });

    address
}

#[tokio::test]
async fn downloads_artifact_over_http() {
    let address = serve(b"hello").await;
    let url = format!("http://{address}/file.bin");

    let manifest_toml = format!(
        r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
publisher = "Acme"
default_scope = "private"

[[software.artifacts]]
id = "app"
source = {{ url = "{url}" }}
verify = {{ sha256 = "{HELLO_SHA256}" }}
installer = {{ kind = "archive.zip", install_to = "app" }}
"#
    );

    let manifest = Manifest::from_toml(&manifest_toml).expect("manifest");
    let plan = manifest.plan("demo-app").expect("software");
    let artifact = &plan.software().artifacts[0];

    let state_dir = tempfile::tempdir().expect("state dir");
    let destination = tempfile::tempdir().expect("destination");

    let mut config = larder_shaul::shaul::Config::default();
    config.state_dir = Some(state_dir.path().to_path_buf());

    let fetcher = ShaulFetcher::new(config).expect("fetcher");

    #[derive(Default)]
    struct RecordingProgress {
        updates: Mutex<Vec<(u64, Option<u64>)>>,
    }

    impl ProgressSink for RecordingProgress {
        fn report(&self, downloaded_bytes: u64, total_bytes: Option<u64>) {
            self.updates
                .lock()
                .expect("updates lock")
                .push((downloaded_bytes, total_bytes));
        }
    }

    let progress = RecordingProgress::default();
    let fetched = fetcher
        .fetch(FetchRequest {
            artifact,
            destination_dir: destination.path(),
            progress: &progress,
        })
        .await
        .expect("download succeeds");

    assert_eq!(std::fs::read(&fetched.path).expect("read file"), b"hello");
    assert_eq!(fetched.size, 5);
    assert!(fetched.path.starts_with(destination.path()));

    let updates = progress.updates.lock().expect("updates lock");
    assert!(!updates.is_empty(), "expected progress updates");
    assert!(
        updates.iter().all(|(_, total)| *total == Some(5)),
        "unexpected progress totals: {updates:?}"
    );
    assert!(
        updates.iter().any(|(downloaded, _)| *downloaded == 5),
        "expected a final progress update: {updates:?}"
    );
}

#[test]
fn connections_are_configurable() {
    let fetcher = ShaulFetcher::with_connections(shaul::Config::default(), 4).expect("fetcher");
    assert_eq!(fetcher.connections(), 4);
}

async fn serve_primary_failure(body: &[u8]) -> (SocketAddr, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let address = listener.local_addr().expect("address");
    let body = body.to_vec();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let recorded = requests.clone();

    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let body = body.clone();
            let requests = recorded.clone();

            tokio::spawn(async move {
                let mut buffer = vec![0_u8; 4096];
                let read = socket.read(&mut buffer).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&buffer[..read]);
                let path = request
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or_default()
                    .to_owned();
                requests.lock().expect("requests").push(path.clone());

                if path == "/primary" {
                    let _ = socket
                        .write_all(
                            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        )
                        .await;
                } else {
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nAccept-Ranges: none\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = socket.write_all(header.as_bytes()).await;
                    let _ = socket.write_all(&body).await;
                }
                let _ = socket.shutdown().await;
            });
        }
    });

    (address, requests)
}

#[tokio::test]
async fn falls_back_to_a_mirror_when_the_primary_fails() {
    let (address, requests) = serve_primary_failure(b"hello").await;
    let primary = format!("http://{address}/primary");
    let mirror = format!("http://{address}/mirror");

    let manifest_toml = format!(
        r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
publisher = "Acme"
default_scope = "private"

[[software.artifacts]]
id = "app"
source = {{ url = "{primary}", mirrors = ["{mirror}"] }}
verify = {{ sha256 = "{HELLO_SHA256}" }}
installer = {{ kind = "archive.zip", install_to = "app" }}
"#
    );
    let manifest = Manifest::from_toml(&manifest_toml).expect("manifest");
    let plan = manifest.plan("demo-app").expect("software");
    let artifact = &plan.software().artifacts[0];

    let state_dir = tempfile::tempdir().expect("state dir");
    let destination = tempfile::tempdir().expect("destination");
    let config = larder_shaul::shaul::Config::builder()
        .state_dir(state_dir.path())
        .build();
    let fetcher = ShaulFetcher::new(config).expect("fetcher");

    let fetched = fetcher
        .fetch(FetchRequest {
            artifact,
            destination_dir: destination.path(),
            progress: &NoopProgress,
        })
        .await
        .expect("mirror download succeeds");

    assert_eq!(std::fs::read(&fetched.path).expect("read file"), b"hello");
    assert_eq!(fetched.size, 5);
    assert!(
        requests
            .lock()
            .expect("requests")
            .iter()
            .any(|path| path == "/mirror"),
        "expected the mirror to be requested"
    );
}

struct NoopProgress;

impl ProgressSink for NoopProgress {
    fn report(&self, _downloaded_bytes: u64, _total_bytes: Option<u64>) {}
}
