use canopy_stage::fencecheck::{reach, targets};
use std::process::ExitCode;

#[tokio::main]
async fn main() -> ExitCode {
    let tailnet = std::env::var("CANOPY_FENCE_TAILNET_IP").ok();
    let lan = std::env::var("CANOPY_FENCE_LAN_IP").ok();
    let mut status = ExitCode::SUCCESS;
    for target in targets(tailnet.as_deref(), lan.as_deref()) {
        let probe = reach(&target.url).await;
        if probe.result == target.expect {
            println!("ok  {}", target.name);
        } else {
            let why = probe.why.map(|s| format!(" ({s})")).unwrap_or_default();
            println!(
                "BAD {}: expected {}, got {}{why}",
                target.name,
                target.expect.word(),
                probe.result.word()
            );
            status = ExitCode::FAILURE;
        }
    }
    status
}
