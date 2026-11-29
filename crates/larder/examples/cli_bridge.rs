//! Bridges larder events and approvals to a terminal UI.
//!
//! Run with: `cargo run -p larder --example cli_bridge`

use std::io::{self, BufRead, Write};
use std::sync::Arc;

use async_trait::async_trait;
use larder::{
    ApprovalBroker, ApprovalDecision, ApprovalRequest, ArtifactBuilder, CallbackSink, Error, Event,
    FetchRequest, FetchedArtifact, Fetcher, InstallCtx, InstalledArtifact, InstalledFile,
    Installer, Manifest, RiskKind, RiskLevel, RiskPolicy, Session, SoftwareBuilder,
};

const HELLO_SHA256: &str = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";

struct BytesFetcher;

#[async_trait]
impl Fetcher for BytesFetcher {
    async fn fetch(&self, request: FetchRequest<'_>) -> Result<FetchedArtifact, Error> {
        std::fs::create_dir_all(request.destination_dir)?;
        let path = request
            .destination_dir
            .join(format!("{}.bin", request.artifact.id));
        std::fs::write(&path, b"hello")?;
        Ok(FetchedArtifact { path, size: 5 })
    }
}

struct MarkerInstaller;

#[async_trait]
impl Installer for MarkerInstaller {
    fn kind(&self) -> &'static str {
        "custom"
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact, Error> {
        std::fs::create_dir_all(ctx.install_root)?;
        let marker = ctx.install_root.join("hello.txt");
        std::fs::write(&marker, b"hello")?;
        Ok(InstalledArtifact {
            artifact_id: ctx.artifact.id.clone(),
            files: vec![InstalledFile { path: marker }],
            directories: Vec::new(),
        })
    }
}

/// Stands in for a GUI approval dialog: prints the request and asks on stdin.
struct ConsoleApproval;

#[async_trait]
impl ApprovalBroker for ConsoleApproval {
    async fn request(&self, request: ApprovalRequest) -> ApprovalDecision {
        println!("\nApproval required: {}", request.summary);
        for risk in &request.risks {
            println!("  - {}: {}", risk.kind, risk.detail);
        }
        print!("Approve? [y/N] ");
        let _ = io::stdout().flush();

        let mut line = String::new();
        if io::stdin().lock().read_line(&mut line).is_err() {
            return ApprovalDecision::Reject;
        }

        if line.trim().eq_ignore_ascii_case("y") {
            ApprovalDecision::Approve
        } else {
            ApprovalDecision::Reject
        }
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> larder::Result<()> {
    let install_root = tempfile::tempdir().expect("install root");
    let work_dir = tempfile::tempdir().expect("work dir");

    // In a GUI host this callback would push an event into the UI channel.
    let sink = Arc::new(CallbackSink::new(|event: Event| {
        if let Some(message) = &event.message {
            println!("[{:?}] {}", event.phase, message);
        } else if let Some(progress) = &event.progress {
            println!(
                "[{:?}] {} / {:?} bytes",
                event.phase, progress.downloaded_bytes, progress.total_bytes
            );
        } else {
            println!("[{:?}] {:?}", event.phase, event.artifact_id);
        }
    }));

    let session = Session::builder()
        .fetcher(Arc::new(BytesFetcher))
        .installer(Arc::new(MarkerInstaller))
        .event_sink(sink)
        .approval_broker(Arc::new(ConsoleApproval))
        .risk_policy(RiskPolicy::default().with(RiskKind::RunScript, RiskLevel::RequireApproval))
        .work_dir(work_dir.path())
        .build()?;

    let manifest = Manifest::builder()
        .software(
            SoftwareBuilder::new()
                .id("demo-app")
                .name("Demo App")
                .version("1.0.0")
                .artifact(
                    ArtifactBuilder::new("app")
                        .source_url("https://example.com/app.bin")
                        .sha256(HELLO_SHA256)
                        .custom("console-demo"),
                ),
        )
        .build()?;

    let plan = manifest.plan("demo-app")?.private_root(install_root.path());
    let outcome = session.install(plan).await?;

    println!("\nInstalled artifacts: {:?}", outcome.installed);
    println!("Install root: {}", outcome.paths.install_root.display());
    println!("Files: {:?}", outcome.paths.files);
    println!("Warnings: {:?}", outcome.warnings);

    Ok(())
}
