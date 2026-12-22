use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use nockvm::noun::NounAllocator;
use tokio::sync::watch;

use crate::observability::status::BridgeStatus;
use crate::observability::tui::types::AlertSeverity;
use crate::shared::types::StopLastBlocks;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopSource {
    KernelEffect,
    PeerBroadcast,
    Local,
}

#[derive(Clone, Debug)]
pub struct StopInfo {
    pub reason: String,
    pub last: Option<StopLastBlocks>,
    pub source: StopSource,
    pub at: SystemTime,
}

#[derive(Clone)]
pub struct StopController {
    tx: watch::Sender<Option<StopInfo>>,
    accept_stops_since_unix_secs: Arc<AtomicU64>,
}

#[derive(Clone)]
pub struct StopHandle {
    rx: watch::Receiver<Option<StopInfo>>,
}

const STARTUP_STOP_CLOCK_SKEW_SECS: u64 = 300;

fn current_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

impl StopController {
    pub fn new() -> (Self, StopHandle) {
        let (tx, rx) = watch::channel(None);
        let accept_since = current_unix_secs().saturating_sub(STARTUP_STOP_CLOCK_SKEW_SECS);
        (
            Self {
                tx,
                accept_stops_since_unix_secs: Arc::new(AtomicU64::new(accept_since)),
            },
            StopHandle { rx },
        )
    }

    pub fn accept_stops_since_unix_secs(&self) -> u64 {
        self.accept_stops_since_unix_secs.load(Ordering::Acquire)
    }

    pub fn handle(&self) -> StopHandle {
        StopHandle {
            rx: self.tx.subscribe(),
        }
    }

    /// Returns `true` if this call atomically transitioned the controller into the stopped state.
    pub fn trigger(&self, info: StopInfo) -> bool {
        let mut pending = Some(info);
        self.tx.send_if_modified(|slot| {
            if slot.is_some() {
                false
            } else {
                *slot = pending.take();
                true
            }
        })
    }

    pub fn mark_recovered_now(&self) {
        self.accept_stops_since_unix_secs
            .store(current_unix_secs().saturating_add(1), Ordering::Release);
    }

    pub fn clear(&self) {
        self.mark_recovered_now();
        let _ = self.tx.send_replace(None);
    }
}

impl StopHandle {
    pub fn is_stopped(&self) -> bool {
        self.rx.borrow().is_some()
    }

    pub fn info(&self) -> Option<StopInfo> {
        self.rx.borrow().clone()
    }
}

pub(crate) async fn trigger_local_stop(
    runtime: Arc<crate::shared::runtime::BridgeRuntimeHandle>,
    stop_controller: StopController,
    bridge_status: BridgeStatus,
    reason: String,
) {
    use tracing::{info, warn};

    let metrics = crate::observability::metrics::init_metrics();
    metrics.stop_local_requests.increment();

    info!(
        target: "bridge.stop",
        reason=%reason,
        "local stop requested"
    );

    let info = StopInfo {
        reason: reason.clone(),
        last: None,
        source: StopSource::Local,
        at: SystemTime::now(),
    };

    if !stop_controller.trigger(info) {
        metrics.stop_local_duplicate.increment();
        info!(
            target: "bridge.stop",
            reason=%reason,
            "local stop already active, ignoring duplicate request"
        );
        return;
    }

    metrics.stop_local_triggered.increment();
    info!(
        target: "bridge.stop",
        reason=%reason,
        "local stop activated immediately; persisting kernel stop state asynchronously"
    );

    bridge_status.push_alert(
        AlertSeverity::Error,
        "Bridge Stopped".to_string(),
        reason.clone(),
        "local-stop".to_string(),
    );

    tokio::spawn(async move {
        let mut resolved_last = None;
        for attempt in 1..=3u8 {
            match tokio::time::timeout(std::time::Duration::from_secs(2), runtime.peek_stop_info())
                .await
            {
                Ok(Ok(Some(last))) => {
                    resolved_last = Some(last);
                    break;
                }
                Ok(Ok(None)) => {
                    info!(
                        target: "bridge.stop",
                        attempt,
                        "no stop-info snapshot available yet while persisting local stop"
                    );
                }
                Ok(Err(err)) => {
                    warn!(
                        target: "bridge.stop",
                        attempt,
                        error=%err,
                        "failed to peek stop-info while persisting local stop"
                    );
                }
                Err(_) => {
                    warn!(
                        target: "bridge.stop",
                        attempt,
                        "timed out peeking stop-info while persisting local stop"
                    );
                }
            }
            if attempt < 3 {
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            }
        }
        if let Some(last) = resolved_last {
            info!(
                target: "bridge.stop",
                "forwarding local stop cause to kernel"
            );
            if let Err(err) = runtime.send_stop(last).await {
                warn!(
                    target: "bridge.stop",
                    error=%err,
                    "failed to poke kernel with stop cause after local stop trigger"
                );
            }
        } else {
            warn!(
                target: "bridge.stop",
                "unable to resolve stop-info after bounded retries; kernel stop poke skipped while local halt remains active"
            );
        }
    });
}

/// Driver for stop effects, propagates stop state locally and to peers.
pub fn create_stop_driver(
    runtime: Arc<crate::shared::runtime::BridgeRuntimeHandle>,
    stop_controller: StopController,
    bridge_status: BridgeStatus,
    signer: Arc<crate::shared::signing::BridgeSigner>,
    peers: Vec<crate::observability::health::PeerEndpoint>,
    self_node_id: u64,
) -> nockapp::driver::IODriverFn {
    use nockapp::driver::{make_driver, NockAppHandle};
    use noun_serde::NounDecode;
    use tracing::warn;

    use crate::shared::ingress::{build_signed_stop_broadcast, spawn_broadcast_stop_to_peers};
    use crate::shared::types::{BridgeEffect, BridgeEffectVariant};

    make_driver(move |handle: NockAppHandle| {
        let runtime = runtime.clone();
        let stop_controller = stop_controller.clone();
        let bridge_status = bridge_status.clone();
        let signer = signer.clone();
        let peers = peers.clone();

        async move {
            loop {
                let effect = match handle.next_effect().await {
                    Ok(effect) => effect,
                    Err(_) => continue,
                };

                let root = unsafe { effect.root() };
                let bridge_effect = {
                    let space = effect.noun_space();
                    match BridgeEffect::from_noun(root, &space) {
                        Ok(effect) => effect,
                        Err(_) => continue,
                    }
                };

                let BridgeEffectVariant::Stop(data) = bridge_effect.variant else {
                    continue;
                };

                let stop_info = StopInfo {
                    reason: data.reason.clone(),
                    last: Some(data.last.clone()),
                    source: StopSource::KernelEffect,
                    at: SystemTime::now(),
                };

                if !stop_controller.trigger(stop_info) {
                    continue;
                }

                bridge_status.push_alert(
                    AlertSeverity::Error,
                    "Bridge Stopped".to_string(),
                    data.reason.clone(),
                    "kernel-stop".to_string(),
                );
                //  Note: poking the kernel with a %stop cause does not cause a %stop effect to get emitted.
                //  a %stop effect CAUSES a corresponding stop poke, which sets the kernel state machine to STOP status.
                if let Err(err) = runtime.send_stop(data.last.clone()).await {
                    warn!(
                        target: "bridge.stop",
                        error=%err,
                        "failed to poke kernel with stop cause"
                    );
                }

                let timestamp = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs();

                match build_signed_stop_broadcast(
                    &signer,
                    self_node_id,
                    data.reason.clone(),
                    Some(&data.last),
                    timestamp,
                )
                .await
                {
                    Ok(msg) => spawn_broadcast_stop_to_peers(&peers, msg, "bridge.stop"),
                    Err(err) => {
                        warn!(
                            target: "bridge.stop",
                            error = %err,
                            "failed to sign outbound stop broadcast"
                        );
                    }
                }
            }
        }
    })
}
