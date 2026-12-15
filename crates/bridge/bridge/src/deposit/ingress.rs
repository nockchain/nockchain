use alloy::primitives::{Address, B256};
use hex::encode;
use tonic::{Request, Response, Status};
use tracing::{info, warn};

use crate::deposit::cache::{
    ProposalStatus as CacheProposalStatus, SignatureAddResult, SignatureData,
};
use crate::deposit::types::DepositId;
use crate::observability::metrics;
use crate::observability::tui::types::AlertSeverity;
use crate::shared::ingress::proto::{
    DepositConfirmationBroadcast, DepositConfirmationBroadcastResponse,
    DepositProposalStatusRequest, DepositProposalStatusResponse, DepositSignatureBroadcast,
    DepositSignatureBroadcastResponse,
};
use crate::shared::ingress::IngressService;
use crate::shared::signing::recover_canonical_eth_signer;

/// Verifies a canonical low-`s` Ethereum signature and recovers the deposit signer address.
pub(crate) fn verify_deposit_signature(
    proposal_hash: &[u8; 32],
    signature: &[u8],
) -> Option<Address> {
    match recover_canonical_eth_signer(proposal_hash, signature) {
        Ok(addr) => Some(addr),
        Err(err) => {
            warn!(
                target: "bridge.ingress",
                error = %err,
                hash = %hex::encode(proposal_hash),
                "failed to verify canonical deposit signature"
            );
            None
        }
    }
}

/// Handles inbound deposit-signature broadcasts from peer bridges.
pub(crate) async fn broadcast_deposit_signature(
    service: &IngressService,
    request: Request<DepositSignatureBroadcast>,
) -> Result<Response<DepositSignatureBroadcastResponse>, Status> {
    let metrics = metrics::init_metrics();
    metrics.ingress_broadcast_signature_requests.increment();
    let req = request.into_inner();

    if req.deposit_id.len() != 120 {
        metrics
            .ingress_broadcast_signature_invalid_deposit_id_len
            .increment();
        return Ok(Response::new(DepositSignatureBroadcastResponse {
            accepted: false,
            error: format!(
                "invalid deposit_id length: expected 120, got {}",
                req.deposit_id.len()
            ),
        }));
    }
    if req.proposal_hash.len() != 32 {
        metrics
            .ingress_broadcast_signature_invalid_proposal_hash_len
            .increment();
        return Ok(Response::new(DepositSignatureBroadcastResponse {
            accepted: false,
            error: format!(
                "invalid proposal_hash length: expected 32, got {}",
                req.proposal_hash.len()
            ),
        }));
    }
    if req.signature.len() != 65 {
        metrics
            .ingress_broadcast_signature_invalid_signature_len
            .increment();
        return Ok(Response::new(DepositSignatureBroadcastResponse {
            accepted: false,
            error: format!(
                "invalid signature length: expected 65, got {}",
                req.signature.len()
            ),
        }));
    }
    if req.signer_address.len() != 20 {
        metrics
            .ingress_broadcast_signature_invalid_signer_address_len
            .increment();
        return Ok(Response::new(DepositSignatureBroadcastResponse {
            accepted: false,
            error: format!(
                "invalid signer_address length: expected 20, got {}",
                req.signer_address.len()
            ),
        }));
    }

    let deposit_id = match DepositId::from_bytes(&req.deposit_id) {
        Ok(id) => id,
        Err(err) => {
            metrics
                .ingress_broadcast_signature_invalid_deposit_id_decode
                .increment();
            return Ok(Response::new(DepositSignatureBroadcastResponse {
                accepted: false,
                error: format!("failed to deserialize deposit_id: {}", err),
            }));
        }
    };

    let signer_address = Address::from_slice(&req.signer_address);
    let mut proposal_hash = [0u8; 32];
    proposal_hash.copy_from_slice(&req.proposal_hash);

    if signer_address == service.deposit_signer().address() {
        metrics.ingress_broadcast_signature_ignored_self.increment();
        tracing::debug!(
            target: "bridge.ingress",
            signer = %signer_address,
            "ignoring self signature broadcast"
        );
        return Ok(Response::new(DepositSignatureBroadcastResponse {
            accepted: true,
            error: String::new(),
        }));
    }

    let signer_is_known = service
        .deposit_signer_address_to_node_id()
        .contains_key(&signer_address);
    if signer_is_known {
        metrics.ingress_broadcast_signature_known_signer.increment();
    } else {
        metrics
            .ingress_broadcast_signature_unknown_signer
            .increment();
        warn!(
            target: "bridge.ingress",
            signer = %signer_address,
            "rejecting deposit signature from unauthorized signer"
        );
        return Ok(Response::new(DepositSignatureBroadcastResponse {
            accepted: false,
            error: "unauthorized signer address".to_string(),
        }));
    }

    let recovered = match recover_canonical_eth_signer(&proposal_hash, &req.signature) {
        Ok(addr) => addr,
        Err(err) => {
            metrics
                .ingress_broadcast_signature_result_invalid
                .increment();
            warn!(
                target: "bridge.ingress",
                deposit_id = %encode(&req.deposit_id),
                signer = %signer_address,
                error = %err,
                "rejecting invalid or non-canonical deposit signature"
            );
            return Ok(Response::new(DepositSignatureBroadcastResponse {
                accepted: false,
                error: err,
            }));
        }
    };
    if recovered != signer_address {
        metrics
            .ingress_broadcast_signature_result_invalid
            .increment();
        warn!(
            target: "bridge.ingress",
            deposit_id = %encode(&req.deposit_id),
            expected = %signer_address,
            recovered = %recovered,
            "rejecting deposit signature with mismatched signer address"
        );
        return Ok(Response::new(DepositSignatureBroadcastResponse {
            accepted: false,
            error: format!(
                "signature address mismatch: expected {}, recovered {}",
                signer_address, recovered
            ),
        }));
    }

    info!(
        target: "bridge.ingress",
        deposit_id = ?deposit_id,
        deposit_id_bytes = %encode(&req.deposit_id),
        signer = %signer_address,
        proposal_hash = %encode(proposal_hash),
        timestamp = req.timestamp,
        "received signature broadcast"
    );

    let existing_state = match service.deposit_proposal_cache().get_state(&deposit_id) {
        Ok(state) => state,
        Err(err) => {
            warn!(
                target: "bridge.ingress",
                error = %err,
                "failed to read proposal cache state"
            );
            None
        }
    };

    if let Some(state) = existing_state.as_ref() {
        metrics
            .ingress_broadcast_signature_known_proposal
            .increment();
        if state.proposal_hash != proposal_hash {
            metrics
                .ingress_broadcast_signature_hash_mismatch
                .increment();
            let expected_hex = encode(state.proposal_hash);
            let received_hex = encode(proposal_hash);
            warn!(
                target: "bridge.ingress",
                deposit_id = %encode(&req.deposit_id),
                signer = %signer_address,
                expected_hash = %expected_hex,
                received_hash = %received_hex,
                "peer signature proposal hash mismatch, possible nonce divergence"
            );
            if service.record_nonce_divergence_alert(
                deposit_id.clone(),
                signer_address,
                proposal_hash,
            ) {
                service.bridge_status().push_alert(
                    AlertSeverity::Error,
                    "Nonce Divergence Suspected".to_string(),
                    format!(
                        "Peer signature proposal hash mismatch for deposit {}. expected={}, received={}, signer={}",
                        encode(&req.deposit_id),
                        expected_hex,
                        received_hex,
                        signer_address
                    ),
                    "nonce-divergence".to_string(),
                );
            }
            return Ok(Response::new(DepositSignatureBroadcastResponse {
                accepted: false,
                error: "proposal hash mismatch (possible nonce divergence)".to_string(),
            }));
        }
    } else {
        metrics
            .ingress_broadcast_signature_unknown_proposal
            .increment();
    }

    let result = service.deposit_proposal_cache().add_signature(
        &deposit_id,
        SignatureData {
            signer_address,
            signature: req.signature.clone(),
            proposal_hash,
            is_mine: false,
        },
        None,
        verify_deposit_signature,
    );

    let proposal_hash_hex = encode(proposal_hash);

    match result {
        Ok(SignatureAddResult::Added) => {
            metrics.ingress_broadcast_signature_result_added.increment();
            info!(
                target: "bridge.ingress",
                deposit_id = ?deposit_id,
                signer = %signer_address,
                "signature added to cache"
            );

            if let Ok(Some(state)) = service.deposit_proposal_cache().get_state(&deposit_id) {
                service.bridge_status().sync_proposal_signatures_from_cache(
                    &proposal_hash_hex,
                    &state,
                    service.deposit_signer_address_to_node_id(),
                    service.node_id(),
                );
            }

            Ok(Response::new(DepositSignatureBroadcastResponse {
                accepted: true,
                error: String::new(),
            }))
        }
        Ok(SignatureAddResult::ThresholdReached) => {
            metrics
                .ingress_broadcast_signature_result_threshold_reached
                .increment();
            info!(
                target: "bridge.ingress",
                deposit_id = ?deposit_id,
                signer = %signer_address,
                "signature added - threshold reached!"
            );

            if let Ok(Some(state)) = service.deposit_proposal_cache().get_state(&deposit_id) {
                service.bridge_status().sync_proposal_signatures_from_cache(
                    &proposal_hash_hex,
                    &state,
                    service.deposit_signer_address_to_node_id(),
                    service.node_id(),
                );
            }

            Ok(Response::new(DepositSignatureBroadcastResponse {
                accepted: true,
                error: String::new(),
            }))
        }
        Ok(SignatureAddResult::Duplicate) => {
            metrics
                .ingress_broadcast_signature_result_duplicate
                .increment();
            info!(
                target: "bridge.ingress",
                deposit_id = ?deposit_id,
                signer = %signer_address,
                "duplicate signature ignored"
            );
            Ok(Response::new(DepositSignatureBroadcastResponse {
                accepted: true,
                error: String::new(),
            }))
        }
        Ok(SignatureAddResult::Stale) => {
            metrics.ingress_broadcast_signature_result_stale.increment();
            info!(
                target: "bridge.ingress",
                deposit_id = ?deposit_id,
                signer = %signer_address,
                "deposit proposal stale (already confirmed), rejecting signature"
            );
            Ok(Response::new(DepositSignatureBroadcastResponse {
                accepted: false,
                error: "deposit proposal stale (already confirmed)".to_string(),
            }))
        }
        Ok(SignatureAddResult::Invalid(msg)) => {
            metrics
                .ingress_broadcast_signature_result_invalid
                .increment();
            warn!(
                target: "bridge.ingress",
                deposit_id = ?deposit_id,
                signer = %signer_address,
                error = %msg,
                "signature verification failed"
            );
            Ok(Response::new(DepositSignatureBroadcastResponse {
                accepted: false,
                error: msg,
            }))
        }
        Err(err) => {
            metrics.ingress_broadcast_signature_result_error.increment();
            warn!(
                target: "bridge.ingress",
                deposit_id = ?deposit_id,
                signer = %signer_address,
                error = %err,
                "cannot add signature to cache (peer may retry)"
            );
            Ok(Response::new(DepositSignatureBroadcastResponse {
                accepted: false,
                error: err,
            }))
        }
    }
}

/// Returns the local proposal status used by peer signature convergence.
pub(crate) async fn get_deposit_proposal_status(
    service: &IngressService,
    request: Request<DepositProposalStatusRequest>,
) -> Result<Response<DepositProposalStatusResponse>, Status> {
    let req = request.into_inner();

    if req.deposit_id.len() != 120 {
        return Err(Status::invalid_argument(format!(
            "invalid deposit_id length: expected 120, got {}",
            req.deposit_id.len()
        )));
    }

    let deposit_id = DepositId::from_bytes(&req.deposit_id).map_err(|err| {
        Status::invalid_argument(format!("failed to deserialize deposit_id: {}", err))
    })?;

    let state = service
        .deposit_proposal_cache()
        .get_state(&deposit_id)
        .map_err(|err| Status::internal(format!("failed to get proposal state: {}", err)))?;

    match state {
        Some(state) => {
            let status_str = match state.status {
                CacheProposalStatus::Collecting => "collecting",
                CacheProposalStatus::Ready => "ready",
                CacheProposalStatus::Posting => "posting",
                CacheProposalStatus::Confirmed => "confirmed",
                CacheProposalStatus::Failed => "failed",
            };

            let signature_count = (state.peer_signatures.len()
                + if state.my_signature.is_some() { 1 } else { 0 })
                as u32;

            let mut signers: Vec<Vec<u8>> = Vec::new();
            if state.my_signature.is_some() {
                signers.push(service.deposit_signer().address().to_vec());
            }
            for addr in state.peer_signatures.keys() {
                signers.push(addr.to_vec());
            }

            info!(
                target: "bridge.ingress",
                deposit_id = ?deposit_id,
                status = status_str,
                signature_count = signature_count,
                "retrieved proposal status"
            );

            Ok(Response::new(DepositProposalStatusResponse {
                status: status_str.to_string(),
                signature_count,
                signers,
                tx_hash: state
                    .confirmed_receipt
                    .map(|receipt| receipt.tx_hash.to_vec()),
            }))
        }
        None => {
            info!(
                target: "bridge.ingress",
                deposit_id = ?deposit_id,
                "proposal not found in cache"
            );
            Ok(Response::new(DepositProposalStatusResponse {
                status: "not_found".to_string(),
                signature_count: 0,
                signers: vec![],
                tx_hash: None,
            }))
        }
    }
}

/// Checks a peer hint against the locally committed proposal and confirmed Base receipt.
pub(crate) async fn broadcast_deposit_confirmation(
    service: &IngressService,
    request: Request<DepositConfirmationBroadcast>,
) -> Result<Response<DepositConfirmationBroadcastResponse>, Status> {
    let req = request.into_inner();
    let mut accepted = false;
    if let (Ok(deposit_id), Ok(proposal_hash), Some(tx_hash)) = (
        DepositId::from_bytes(&req.deposit_id),
        <[u8; 32]>::try_from(req.proposal_hash.as_slice()),
        deposit_tx_hash_hint(&req.tx_hash),
    ) {
        let cache = service.deposit_proposal_cache();
        if let Some((proposal, confirmed_receipt)) = cache
            .proposal_for_settlement(&deposit_id, &proposal_hash)
            .map_err(Status::internal)?
        {
            // The peer's block number and timestamp do not establish inclusion
            // or finality. The hash is only a locator for our own Base provider.
            if let Some(receipt) = confirmed_receipt {
                accepted = receipt.tx_hash == tx_hash;
            } else if let Some(receipt) = service
                .check_base_deposit_receipt(&proposal, tx_hash)
                .await?
            {
                accepted = cache
                    .mark_confirmed(&deposit_id, &proposal_hash, receipt)
                    .map_err(Status::internal)?
                    .is_some();
                if accepted {
                    service
                        .bridge_status()
                        .confirm_deposit_proposal(&hex::encode(proposal_hash), receipt);
                }
            }
        }
    }
    Ok(Response::new(DepositConfirmationBroadcastResponse {
        accepted,
    }))
}

fn deposit_tx_hash_hint(bytes: &[u8]) -> Option<B256> {
    if let Ok(raw) = <[u8; 32]>::try_from(bytes) {
        return Some(B256::from(raw));
    }
    // Existing senders also use the ASCII hex form of the Base hash.
    let mut hash = [0; 32];
    hex::decode_to_slice(bytes.strip_prefix(b"0x").unwrap_or(bytes), &mut hash).ok()?;
    Some(B256::from(hash))
}
