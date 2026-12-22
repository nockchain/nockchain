use std::collections::HashSet;
use std::fmt::Display;
use std::future::IntoFuture;
use std::time::{Duration, Instant};

use alloy::consensus::TxReceipt;
use alloy::primitives::{keccak256, Address, Bytes, B256, U256};
use alloy::providers::{DynProvider, Provider};
use alloy::rpc::types::eth::{BlockId, BlockNumberOrTag, Filter, Log};
use alloy::sol_types::SolEvent;
use async_trait::async_trait;
use op_alloy::network::Optimism;

use crate::deposit::ports::{
    BaseContractPort, ConfirmedDepositReceipt, DepositReceiptPort, DepositReconciliation,
    DepositSettlementCandidate,
};
use crate::deposit::types::{DepositSubmission, NockDepositRequestData};
use crate::shared::base::{BaseBridge, MessageInboxContract, NOCK_BASE_PER_NICK};
use crate::shared::errors::BridgeError;
use crate::shared::types::Tip5Hash;

const DEPOSIT_QUERY_TIMEOUT: Duration = Duration::from_secs(10);
const DEPOSIT_LOG_BLOCK_WINDOW: u64 = 1_000;
const MIN_DEPOSIT_LOG_BLOCK_WINDOW: u64 = 100;
const PRUNED_FALLBACK_LOG_WINDOWS: u64 = 4;
const PRUNED_DEEP_FALLBACK_LOG_WINDOWS: u64 = 16;
const PRUNED_DEEP_LOG_BLOCK_WINDOW: u64 = 10_000;
const PRUNED_DEEP_MAX_LOG_QUERIES: usize = 64;
const DEPOSIT_LOG_TOPIC_LIMIT: usize = 64;

/// Result of a successful deposit submission to Base.
#[derive(Clone, Debug)]
pub struct DepositSubmissionResult {
    /// Transaction hash on Base.
    pub tx_hash: String,
    /// Block number where the transaction was included.
    pub block_number: u64,
}

impl BaseBridge {
    /// Submit a deposit to Base, converting nicks to NOCK base units (ERC-20).
    /// 1 NOCK = 10^16 base units, 1 NOCK = 65,536 nicks, so 1 nick = NOCK_BASE_PER_NICK.
    /// Conversion: amount_base = nicks * NOCK_BASE_PER_NICK.
    pub async fn submit_deposit(
        &self,
        submission: DepositSubmission,
    ) -> Result<DepositSubmissionResult, BridgeError> {
        let recipient = Address::from(submission.recipient);
        let amount = U256::from(submission.amount) * U256::from(NOCK_BASE_PER_NICK);
        let block_height = U256::from(submission.block_height);

        tracing::info!(
            recipient = %recipient,
            amount = %amount,
            block_height = %block_height,
            "Submitting deposit to Base",
        );

        let eth_sigs = submission
            .signatures
            .eth_signatures
            .into_iter()
            .map(|sig| Bytes::from(sig.into_vec()))
            .collect::<Vec<Bytes>>();

        let inbox = MessageInboxContract::new(self.inbox_contract_address(), self.provider());
        let tx_id_sol = MessageInboxContract::Tip5Hash {
            limbs: submission.tx_id.to_array(),
        };
        let name_first_sol = MessageInboxContract::Tip5Hash {
            limbs: submission.name_first.to_array(),
        };
        let name_last_sol = MessageInboxContract::Tip5Hash {
            limbs: submission.name_last.to_array(),
        };
        let as_of_sol = MessageInboxContract::Tip5Hash {
            limbs: submission.as_of.to_array(),
        };

        let submit = inbox
            .submitDeposit(
                tx_id_sol,
                name_first_sol,
                name_last_sol,
                recipient,
                amount,
                block_height,
                as_of_sol,
                U256::from(submission.nonce),
                eth_sigs,
            )
            .from(self.default_signer_address());

        let pending_tx = submit
            .send()
            .await
            .map_err(|e| BridgeError::BaseBridgeSubmission(format!("Transaction failed: {e}")))?;

        let receipt = pending_tx
            .get_receipt()
            .await
            .map_err(|e| BridgeError::BaseBridgeSubmission(format!("Receipt failed: {e}")))?;

        let tx_hash = format!("{:?}", receipt.inner.transaction_hash);
        let block_number = receipt.inner.block_number.ok_or_else(|| {
            BridgeError::BaseBridgeSubmission(format!("Receipt missing block number: {tx_hash}"))
        })?;
        let status_ok = receipt
            .inner
            .inner
            .receipt
            .as_receipt()
            .status
            .coerce_status();

        if !status_ok {
            return Err(BridgeError::BaseBridgeSubmission(format!(
                "Transaction reverted (status=0) tx_hash={tx_hash}"
            )));
        }

        tracing::info!(
            tx_hash = %tx_hash,
            block_number = %block_number,
            "Deposit submitted successfully!"
        );

        Ok(DepositSubmissionResult {
            tx_hash,
            block_number,
        })
    }

    /// Query the last deposit nonce from the MessageInbox contract.
    pub async fn get_last_deposit_nonce(&self) -> Result<u64, BridgeError> {
        let provider = self.provider();
        let inbox = MessageInboxContract::new(self.inbox_contract_address(), &provider);
        let nonce = base_query(
            "query latest lastDepositNonce",
            inbox.lastDepositNonce().call(),
        )
        .await?;
        deposit_nonce(nonce)
    }

    /// Query whether a nockchain txId has already been processed on-chain.
    pub async fn is_deposit_processed(&self, tx_id: &Tip5Hash) -> Result<bool, BridgeError> {
        use tiny_keccak::{Hasher, Keccak};

        let inbox = MessageInboxContract::new(self.inbox_contract_address(), self.provider());
        let mut hasher = Keccak::v256();
        hasher.update(&tx_id.to_be_limb_bytes());
        let mut out = [0u8; 32];
        hasher.finalize(&mut out);

        base_query(
            "query processedDeposits",
            inbox.processedDeposits(B256::from_slice(&out)).call(),
        )
        .await
    }
}

async fn base_query<T, E: Display>(
    operation: &str,
    query: impl IntoFuture<Output = Result<T, E>>,
) -> Result<T, BridgeError> {
    tokio::time::timeout(DEPOSIT_QUERY_TIMEOUT, query.into_future())
        .await
        .map_err(|_| BridgeError::BaseBridgeQuery(format!("{operation} timed out")))?
        .map_err(|err| BridgeError::BaseBridgeQuery(format!("{operation}: {err}")))
}

fn deposit_nonce(raw: U256) -> Result<u64, BridgeError> {
    if raw > U256::from(u64::MAX) {
        return Err(BridgeError::ValueConversion(
            "Base deposit nonce exceeds u64 range".into(),
        ));
    }
    Ok(raw.to::<u64>())
}

fn historical_deposit_nonce(raw: &[u8]) -> Result<u64, BridgeError> {
    match raw.len() {
        // The inbox may not yet have been deployed at a historical height.
        0 => Ok(0),
        32 => deposit_nonce(U256::from_be_slice(raw)),
        _ => Err(BridgeError::BaseBridgeQuery(
            "invalid lastDepositNonce response".into(),
        )),
    }
}

async fn block_hash(provider: &DynProvider<Optimism>, height: u64) -> Result<B256, BridgeError> {
    let block = base_query(
        "query canonical Base block",
        provider.get_block_by_number(BlockNumberOrTag::Number(height)),
    )
    .await?
    .ok_or_else(|| BridgeError::BaseBridgeQuery(format!("Base block {height} unavailable")))?;
    if block.header.inner.number != height {
        return Err(BridgeError::BaseBridgeQuery(format!(
            "incorrect Base header returned for block {height}"
        )));
    }
    Ok(block.header.hash)
}

fn decode_deposit_event(
    inbox: Address,
    log: &Log,
) -> Result<Option<MessageInboxContract::DepositProcessed>, BridgeError> {
    if log.address() != inbox
        || log.removed
        || log.topics().first() != Some(&MessageInboxContract::DepositProcessed::SIGNATURE_HASH)
    {
        return Ok(None);
    }
    MessageInboxContract::DepositProcessed::decode_raw_log_validate(
        log.topics().iter().copied(),
        log.data().data.as_ref(),
    )
    .map(Some)
    .map_err(|err| BridgeError::BaseBridgeQuery(format!("decode DepositProcessed log: {err}")))
}

fn matches_deposit_event(
    event: &MessageInboxContract::DepositProcessed,
    proposal: &NockDepositRequestData,
) -> bool {
    event.nonce == U256::from(proposal.nonce)
        && event.txIdFull.limbs == proposal.tx_id.to_array()
        && event.nameFirst.limbs == proposal.name.first.to_array()
        && event.nameLast.limbs == proposal.name.last.to_array()
        && event.recipient.as_slice() == proposal.recipient.as_bytes()
        && event.amount == U256::from(proposal.amount) * U256::from(NOCK_BASE_PER_NICK)
        && event.blockHeight == U256::from(proposal.block_height)
        && event.asOf.limbs == proposal.as_of.to_array()
        && event.txId == keccak256(proposal.tx_id.to_be_limb_bytes())
        && event.nameFirstHash == keccak256(proposal.name.first.to_be_limb_bytes())
}

async fn confirm_receipt(
    provider: &DynProvider<Optimism>,
    inbox: Address,
    confirmation_depth: u64,
    proposal: &NockDepositRequestData,
    tx_hash: B256,
) -> Result<Option<ConfirmedDepositReceipt>, BridgeError> {
    let Some(receipt) = base_query(
        "query Base deposit receipt",
        provider.get_transaction_receipt(tx_hash),
    )
    .await?
    else {
        return Ok(None);
    };
    let receipt = receipt.inner;
    if receipt.transaction_hash != tx_hash || !receipt.inner.status() {
        return Ok(None);
    }
    let (Some(block_number), Some(receipt_block_hash)) = (receipt.block_number, receipt.block_hash)
    else {
        return Err(BridgeError::BaseBridgeQuery(
            "Base deposit receipt is missing block metadata".into(),
        ));
    };
    let mut matching_log = false;
    for log in receipt.inner.logs() {
        let Some(event) = decode_deposit_event(inbox, log)? else {
            continue;
        };
        if matches_deposit_event(&event, proposal)
            && log.transaction_hash == Some(receipt.transaction_hash)
            && log.block_number == Some(block_number)
            && log.block_hash == Some(receipt_block_hash)
        {
            matching_log = true;
            break;
        }
    }
    if !matching_log {
        return Ok(None);
    }
    let tip = base_query(
        "query Base tip for deposit receipt",
        provider.get_block_number(),
    )
    .await?;
    if tip
        .checked_sub(confirmation_depth)
        .is_none_or(|confirmed| block_number > confirmed)
        || block_hash(provider, block_number).await? != receipt_block_hash
    {
        return Ok(None);
    }
    Ok(Some(ConfirmedDepositReceipt {
        tx_hash: receipt.transaction_hash,
        block_number,
    }))
}

fn is_unsupported_block_hash_error(err: &BridgeError) -> bool {
    let msg = err.to_string().to_ascii_lowercase();
    msg.contains("invalid params")
        || msg.contains("invalid argument")
        || msg.contains("block hash")
        || msg.contains("eip-1898")
        || msg.contains("cannot unmarshal")
        || msg.contains("unsupported")
}

fn is_pruned_historical_state_error(err: &BridgeError) -> bool {
    let msg = err.to_string().to_ascii_lowercase();
    msg.contains("missing trie node")
        || msg.contains("historical state")
        || msg.contains("state is not available")
        || msg.contains("state not available")
        || (msg.contains("state 0x") && msg.contains("is not available"))
        || msg.contains("state history")
        || msg.contains("old data not available")
        || msg.contains("distance to target block exceeds")
        || msg.contains("pruned")
        || msg.contains("archive")
}

fn is_log_range_too_large_error(err: &BridgeError) -> bool {
    let msg = err.to_string().to_ascii_lowercase();
    if msg.contains("rate limit")
        || msg.contains("compute unit")
        || msg.contains("quota")
        || msg.contains("429")
        || msg.contains("timed out")
        || msg.contains("timeout")
    {
        return false;
    }
    msg.contains("block range")
        || msg.contains("query returned more than")
        || msg.contains("log response size exceeded")
        || msg.contains("max range")
        || msg.contains("more than 10000 results")
        || msg.contains("too many results")
        || msg.contains("range is too large")
}

async fn query_logs_adaptive_bounded(
    provider: &DynProvider<Optimism>,
    inbox_address: Address,
    topics: &[B256],
    start: u64,
    end: u64,
    log_queries: &mut usize,
    max_queries: Option<usize>,
) -> Result<(Vec<Log>, bool), BridgeError> {
    let mut stack = vec![(start, end)];
    let mut all_logs = Vec::new();
    while let Some((from, to)) = stack.pop() {
        if max_queries.is_some_and(|limit| *log_queries >= limit) {
            return Ok((all_logs, false));
        }
        let mut filter = Filter::new()
            .address(inbox_address)
            .event_signature(MessageInboxContract::DepositProcessed::SIGNATURE_HASH)
            .from_block(from)
            .to_block(to);
        if !topics.is_empty() {
            filter = filter.topic1(topics.to_vec());
        }
        match base_query(
            "query confirmed DepositProcessed logs",
            provider.get_logs(&filter),
        )
        .await
        {
            Ok(mut logs) => {
                *log_queries += 1;
                all_logs.append(&mut logs);
            }
            Err(err)
                if is_log_range_too_large_error(&err)
                    && to.saturating_sub(from).saturating_add(1) > MIN_DEPOSIT_LOG_BLOCK_WINDOW =>
            {
                let mid = from + (to - from) / 2;
                stack.push((mid + 1, to));
                stack.push((from, mid));
            }
            Err(err) => return Err(err),
        }
    }
    Ok((all_logs, true))
}

async fn query_logs_adaptive(
    provider: &DynProvider<Optimism>,
    inbox_address: Address,
    topics: &[B256],
    start: u64,
    end: u64,
    log_queries: &mut usize,
) -> Result<Vec<Log>, BridgeError> {
    let (logs, _) = query_logs_adaptive_bounded(
        provider, inbox_address, topics, start, end, log_queries, None,
    )
    .await?;
    Ok(logs)
}

#[allow(clippy::too_many_arguments)]
async fn scan_deposit_logs_window_bounded(
    provider: &DynProvider<Optimism>,
    inbox_address: Address,
    confirmed_block: u64,
    anchor: B256,
    start: u64,
    end: u64,
    deposits: &[DepositSettlementCandidate],
    result: &mut DepositReconciliation,
    log_queries: &mut usize,
    logs_examined: &mut usize,
    max_queries: Option<usize>,
) -> Result<bool, BridgeError> {
    let mut complete = true;
    for chunk in deposits.chunks(DEPOSIT_LOG_TOPIC_LIMIT) {
        let topics = chunk
            .iter()
            .map(|candidate| keccak256(candidate.proposal.tx_id.to_be_limb_bytes()))
            .collect::<Vec<_>>();
        let (logs, chunk_complete) = query_logs_adaptive_bounded(
            provider, inbox_address, &topics, start, end, log_queries, max_queries,
        )
        .await?;
        if !chunk_complete {
            complete = false;
        }
        // Canonical eth_getLogs contains only logs committed by successful
        // transactions. Confirm against the exact event, not just its index.
        *logs_examined += logs.len();
        for log in logs {
            let (Some(event), Some(block_number), Some(tx_hash), Some(log_block_hash)) = (
                decode_deposit_event(inbox_address, &log)?,
                log.block_number,
                log.transaction_hash,
                log.block_hash,
            ) else {
                return Err(BridgeError::BaseBridgeQuery(
                    "inconsistent DepositProcessed log metadata".into(),
                ));
            };
            if !(start..=end).contains(&block_number)
                || (block_number == confirmed_block && log_block_hash != anchor)
            {
                return Err(BridgeError::BaseBridgeQuery(
                    "DepositProcessed log outside the confirmed view".into(),
                ));
            }
            let nonce = deposit_nonce(event.nonce)?;
            if let Ok(index) =
                chunk.binary_search_by_key(&nonce, |candidate| candidate.proposal.nonce)
            {
                let candidate = &chunk[index];
                if matches_deposit_event(&event, &candidate.proposal) {
                    result.receipts.insert(
                        candidate.proposal_hash,
                        ConfirmedDepositReceipt {
                            tx_hash,
                            block_number,
                        },
                    );
                }
            }
        }
        if !complete {
            break;
        }
    }
    Ok(complete)
}

#[allow(clippy::too_many_arguments)]
async fn scan_deposit_logs_window(
    provider: &DynProvider<Optimism>,
    inbox_address: Address,
    confirmed_block: u64,
    anchor: B256,
    start: u64,
    end: u64,
    deposits: &[DepositSettlementCandidate],
    result: &mut DepositReconciliation,
    log_queries: &mut usize,
    logs_examined: &mut usize,
) -> Result<(), BridgeError> {
    scan_deposit_logs_window_bounded(
        provider, inbox_address, confirmed_block, anchor, start, end, deposits, result,
        log_queries, logs_examined, None,
    )
    .await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn scan_pruned_fallback_windows(
    provider: &DynProvider<Optimism>,
    inbox_address: Address,
    confirmed_block: u64,
    anchor: B256,
    min_start: u64,
    max_end: u64,
    deposits: &[DepositSettlementCandidate],
    result: &mut DepositReconciliation,
    log_queries: &mut usize,
    logs_examined: &mut usize,
) -> Result<Option<u64>, BridgeError> {
    let mut window_end = max_end;
    for _ in 0..PRUNED_FALLBACK_LOG_WINDOWS {
        let window_start = window_end
            .saturating_sub(DEPOSIT_LOG_BLOCK_WINDOW - 1)
            .max(min_start);
        scan_deposit_logs_window(
            provider, inbox_address, confirmed_block, anchor, window_start, window_end, deposits,
            result, log_queries, logs_examined,
        )
        .await?;
        let all_matched = deposits
            .iter()
            .all(|candidate| result.receipts.contains_key(&candidate.proposal_hash));
        if all_matched || window_start == min_start {
            return Ok(None);
        }
        window_end = window_start - 1;
    }
    Ok(Some(window_end))
}

/// Where to check `processedDeposits(tx_id)` for candidates still unmatched
/// after the recent pruned fallback log windows.
enum ProcessedLookupScope<'a> {
    /// Historical state at `confirmed_block` is available (bisection-pruned
    /// path), so `processedDeposits` can be queried directly at
    /// `confirmed_block` without leaking unconfirmed `(confirmed_block, tip]`
    /// settlements.
    ConfirmedBlock,
    /// Historical state at `confirmed_block` is pruned, so `processedDeposits`
    /// is queried at `tip` while excluding any `tx_id` already observed in
    /// unconfirmed `(confirmed_block + 1)..=tip` logs.
    TipExcludingUnconfirmed {
        tip: u64,
        unconfirmed_tx_ids: &'a HashSet<B256>,
    },
}

async fn query_deposit_processed_at_confirmed(
    inbox: &MessageInboxContract::MessageInboxInstance<&DynProvider<Optimism>, Optimism>,
    tx_id_hash: B256,
    confirmed_block: u64,
    anchor: B256,
    scope: &ProcessedLookupScope<'_>,
) -> Result<bool, BridgeError> {
    match scope {
        ProcessedLookupScope::ConfirmedBlock => {
            match base_query(
                "query confirmed processedDeposits during pruned fallback",
                inbox
                    .processedDeposits(tx_id_hash)
                    .block(BlockId::hash_canonical(anchor))
                    .call(),
            )
            .await
            {
                Ok(processed) => Ok(processed),
                Err(err) if is_unsupported_block_hash_error(&err) => {
                    tracing::debug!(
                        target: "bridge.deposit.settlement",
                        confirmed_block,
                        error = %err,
                        "Base RPC rejected EIP-1898 block hash call for processedDeposits; retrying with block number"
                    );
                    base_query(
                        "query confirmed processedDeposits by number during pruned fallback",
                        inbox
                            .processedDeposits(tx_id_hash)
                            .block(BlockId::number(confirmed_block))
                            .call(),
                    )
                    .await
                }
                Err(err) => Err(err),
            }
        }
        ProcessedLookupScope::TipExcludingUnconfirmed {
            tip,
            unconfirmed_tx_ids,
        } => {
            // `MessageInbox.submitDeposit` enforces `!processedDeposits[txId]`,
            // so a tx_id emitted in `(confirmed_block + 1)..=tip` cannot also
            // have settled at `<= confirmed_block`.
            if unconfirmed_tx_ids.contains(&tx_id_hash) {
                return Ok(false);
            }
            base_query(
                "query tip processedDeposits during pruned fallback",
                inbox
                    .processedDeposits(tx_id_hash)
                    .block(BlockId::number(*tip))
                    .call(),
            )
            .await
        }
    }
}

/// Reconciles `deposits` across `min_start..=max_end` when historical state is
/// pruned. For any candidate still unmatched after the recent window scan,
/// determines whether it was processed at or before `confirmed_block`:
/// - `false` proves the deposit was not processed at `<= confirmed_block`, so
///   we do NOT clamp `confirmed_nonce` below it (allowing the caller to fail
///   closed on a real unsettled nonce gap).
/// - `true` proves it was processed earlier, triggering a bounded deep topic-
///   filtered backwards scan so older deposits still confirm after downtime;
///   only if the deep scan hits its budget before reaching `min_start` do we
///   return the lowest remaining unverified nonce to clamp `confirmed_nonce`.
#[allow(clippy::too_many_arguments)]
async fn reconcile_pruned_range(
    provider: &DynProvider<Optimism>,
    inbox_address: Address,
    processed_scope: ProcessedLookupScope<'_>,
    confirmed_block: u64,
    anchor: B256,
    min_start: u64,
    max_end: u64,
    deposits: &[DepositSettlementCandidate],
    result: &mut DepositReconciliation,
    log_queries: &mut usize,
    logs_examined: &mut usize,
) -> Result<Option<u64>, BridgeError> {
    let next_unscanned_end = scan_pruned_fallback_windows(
        provider, inbox_address, confirmed_block, anchor, min_start, max_end, deposits, result,
        log_queries, logs_examined,
    )
    .await?;

    let unmatched: Vec<DepositSettlementCandidate> = deposits
        .iter()
        .filter(|candidate| !result.receipts.contains_key(&candidate.proposal_hash))
        .cloned()
        .collect();
    if unmatched.is_empty() {
        return Ok(None);
    }

    let inbox = MessageInboxContract::new(inbox_address, provider);
    let mut processed_unmatched = Vec::new();
    for candidate in unmatched {
        let tx_id_hash = keccak256(candidate.proposal.tx_id.to_be_limb_bytes());
        let processed = query_deposit_processed_at_confirmed(
            &inbox, tx_id_hash, confirmed_block, anchor, &processed_scope,
        )
        .await?;
        if processed {
            processed_unmatched.push(candidate);
        }
    }

    if processed_unmatched.is_empty() {
        return Ok(None);
    }

    let Some(mut deep_end) = next_unscanned_end else {
        return Ok(None);
    };

    let deep_query_limit = log_queries.saturating_add(PRUNED_DEEP_MAX_LOG_QUERIES);
    let mut reached_min_start = false;
    let mut remaining = processed_unmatched;
    for _ in 0..PRUNED_DEEP_FALLBACK_LOG_WINDOWS {
        let window_start = deep_end
            .saturating_sub(PRUNED_DEEP_LOG_BLOCK_WINDOW - 1)
            .max(min_start);
        let complete = scan_deposit_logs_window_bounded(
            provider,
            inbox_address,
            confirmed_block,
            anchor,
            window_start,
            deep_end,
            &remaining,
            result,
            log_queries,
            logs_examined,
            Some(deep_query_limit),
        )
        .await?;
        remaining.retain(|candidate| !result.receipts.contains_key(&candidate.proposal_hash));
        if remaining.is_empty() {
            return Ok(None);
        }
        if !complete {
            break;
        }
        if window_start == min_start {
            reached_min_start = true;
            break;
        }
        deep_end = window_start - 1;
    }

    if reached_min_start {
        return Ok(None);
    }

    let min_unverified = remaining
        .iter()
        .map(|candidate| candidate.proposal.nonce)
        .min();
    if let Some(nonce) = min_unverified {
        tracing::warn!(
            target: "bridge.deposit.settlement",
            min_unverified_nonce = nonce,
            remaining_count = remaining.len(),
            scanned_down_to = deep_end,
            "processed Base deposit(s) not located within bounded pruned deep log scan; clamping confirmed_nonce (configure an archive RPC for deeper history)"
        );
    }
    Ok(min_unverified)
}

async fn reconcile_receipts(
    provider: &DynProvider<Optimism>,
    inbox_address: Address,
    confirmation_depth: u64,
    candidates: &[DepositSettlementCandidate],
) -> Result<DepositReconciliation, BridgeError> {
    let started = Instant::now();
    let tip = base_query(
        "query Base tip for reconciliation",
        provider.get_block_number(),
    )
    .await?;
    let Some(confirmed_block) = tip.checked_sub(confirmation_depth) else {
        return Ok(DepositReconciliation::default());
    };
    let anchor = block_hash(provider, confirmed_block).await?;
    let inbox = MessageInboxContract::new(inbox_address, provider);
    let confirmed_raw = match base_query(
        "query confirmed lastDepositNonce",
        inbox
            .lastDepositNonce()
            .block(BlockId::hash_canonical(anchor))
            .call_raw(),
    )
    .await
    {
        Ok(raw) => Ok(raw),
        Err(err) if is_unsupported_block_hash_error(&err) => {
            tracing::debug!(
                target: "bridge.deposit.settlement",
                confirmed_block,
                error = %err,
                "Base RPC rejected EIP-1898 block hash call; retrying with block number"
            );
            base_query(
                "query confirmed lastDepositNonce by number",
                inbox
                    .lastDepositNonce()
                    .block(BlockId::number(confirmed_block))
                    .call_raw(),
            )
            .await
        }
        Err(err) => Err(err),
    };

    let (mut nonce_probes, mut log_queries, mut logs_examined) = (0, 0, 0);
    let confirmed_raw = match confirmed_raw {
        Ok(raw) => raw,
        Err(err) if is_pruned_historical_state_error(&err) => {
            tracing::warn!(
                target: "bridge.deposit.settlement",
                confirmed_block,
                error = %err,
                "Base RPC pruned historical state at confirmed block; reconstructing confirmed cursor from tip and unconfirmed logs"
            );
            let tip_hash = if confirmed_block == tip {
                anchor
            } else {
                block_hash(provider, tip).await?
            };
            let latest_raw = base_query(
                "query tip lastDepositNonce during pruned fallback",
                inbox
                    .lastDepositNonce()
                    .block(BlockId::number(tip))
                    .call_raw(),
            )
            .await?;
            let latest_nonce = historical_deposit_nonce(&latest_raw)?;
            if latest_nonce == 0 {
                if block_hash(provider, confirmed_block).await? != anchor
                    || (confirmed_block < tip && block_hash(provider, tip).await? != tip_hash)
                {
                    return Err(BridgeError::BaseBridgeQuery(
                        "Base confirmed block changed during deposit reconciliation".into(),
                    ));
                }
                return Ok(DepositReconciliation::default());
            }

            let mut min_unconfirmed_nonce: Option<u64> = None;
            let mut unconfirmed_tx_ids: HashSet<B256> = HashSet::new();
            if confirmed_block < tip {
                let unconfirmed_logs = query_logs_adaptive(
                    provider,
                    inbox_address,
                    &[],
                    confirmed_block + 1,
                    tip,
                    &mut log_queries,
                )
                .await?;
                logs_examined += unconfirmed_logs.len();
                for log in unconfirmed_logs {
                    let (Some(event), Some(block_number), Some(log_block_hash)) = (
                        decode_deposit_event(inbox_address, &log)?,
                        log.block_number,
                        log.block_hash,
                    ) else {
                        return Err(BridgeError::BaseBridgeQuery(
                            "inconsistent unconfirmed DepositProcessed log metadata".into(),
                        ));
                    };
                    if !((confirmed_block + 1)..=tip).contains(&block_number)
                        || (block_number == tip && log_block_hash != tip_hash)
                    {
                        return Err(BridgeError::BaseBridgeQuery(
                            "unconfirmed DepositProcessed log outside tip view".into(),
                        ));
                    }
                    let nonce = deposit_nonce(event.nonce)?;
                    min_unconfirmed_nonce =
                        Some(min_unconfirmed_nonce.map_or(nonce, |prev| prev.min(nonce)));
                    unconfirmed_tx_ids.insert(event.txId);
                }
            }

            let (initial_confirmed_nonce, scan_upper_nonce, exact_confirmed_nonce) =
                match min_unconfirmed_nonce {
                    None => (latest_nonce, latest_nonce, true),
                    Some(min_unc) => (0, min_unc.saturating_sub(1).min(latest_nonce), false),
                };

            let eligible = candidates
                .partition_point(|candidate| candidate.proposal.nonce <= scan_upper_nonce);
            let mut result = DepositReconciliation {
                confirmed_nonce: initial_confirmed_nonce,
                ..Default::default()
            };
            if eligible > 0 {
                let pruned_unverified = reconcile_pruned_range(
                    provider,
                    inbox_address,
                    ProcessedLookupScope::TipExcludingUnconfirmed {
                        tip,
                        unconfirmed_tx_ids: &unconfirmed_tx_ids,
                    },
                    confirmed_block,
                    anchor,
                    0,
                    confirmed_block,
                    &candidates[..eligible],
                    &mut result,
                    &mut log_queries,
                    &mut logs_examined,
                )
                .await?;
                if !exact_confirmed_nonce {
                    // Unconfirmed deposits exist in (confirmed_block, tip]; only
                    // advance confirmed_nonce to the highest verified receipt at
                    // <= confirmed_block until those deposits confirm.
                    result.confirmed_nonce = candidates[..eligible]
                        .iter()
                        .filter(|candidate| result.receipts.contains_key(&candidate.proposal_hash))
                        .map(|candidate| candidate.proposal.nonce)
                        .max()
                        .unwrap_or(0);
                }
                // Always clamp confirmed_nonce below any processed deposit whose
                // receipt fell outside the bounded deep scan so a later verified
                // receipt cannot synthesize a false nonce gap for that deposit.
                if let Some(unverified_nonce) = pruned_unverified {
                    result.confirmed_nonce = result
                        .confirmed_nonce
                        .min(unverified_nonce.saturating_sub(1));
                }
            }
            if block_hash(provider, confirmed_block).await? != anchor
                || (confirmed_block < tip && block_hash(provider, tip).await? != tip_hash)
            {
                return Err(BridgeError::BaseBridgeQuery(
                    "Base confirmed block changed during deposit reconciliation".into(),
                ));
            }
            tracing::debug!(
                target: "bridge.deposit.settlement",
                confirmed_block,
                confirmed_nonce = result.confirmed_nonce,
                eligible,
                log_queries,
                logs_examined,
                receipts = result.receipts.len(),
                elapsed_us = started.elapsed().as_micros() as u64,
                "reconciled Base deposit receipts via pruned confirmed-block fallback"
            );
            return Ok(result);
        }
        Err(err) => return Err(err),
    };
    let confirmed_nonce = historical_deposit_nonce(&confirmed_raw)?;
    let eligible =
        candidates.partition_point(|candidate| candidate.proposal.nonce <= confirmed_nonce);
    let mut result = DepositReconciliation {
        confirmed_nonce,
        ..Default::default()
    };
    if eligible == 0 {
        return Ok(result);
    }

    // Use the strictly increasing nonce cursor only to locate bounded log
    // windows. The recent window normally covers all new settlements; split
    // older ranges by their historical cursor rather than scanning Base history.
    let mut ranges = vec![(0, confirmed_block, &candidates[..eligible])];
    let mut pruned_unverified_nonce: Option<u64> = None;
    while let Some((start, end, deposits)) = ranges.pop() {
        if end - start >= DEPOSIT_LOG_BLOCK_WINDOW {
            let split = if end == confirmed_block {
                end - DEPOSIT_LOG_BLOCK_WINDOW
            } else {
                start + (end - start) / 2
            };
            let raw = match base_query(
                "query historical lastDepositNonce",
                inbox
                    .lastDepositNonce()
                    .block(BlockId::number(split))
                    .call_raw(),
            )
            .await
            {
                Ok(raw) => raw,
                Err(err) if is_pruned_historical_state_error(&err) => {
                    tracing::warn!(
                        target: "bridge.deposit.settlement",
                        split,
                        start,
                        end,
                        error = %err,
                        "Base RPC pruned historical state during nonce bisection; falling back to recent DepositProcessed logs"
                    );
                    if let Some(min_unverified) = reconcile_pruned_range(
                        provider,
                        inbox_address,
                        ProcessedLookupScope::ConfirmedBlock,
                        confirmed_block,
                        anchor,
                        start,
                        end,
                        deposits,
                        &mut result,
                        &mut log_queries,
                        &mut logs_examined,
                    )
                    .await?
                    {
                        pruned_unverified_nonce = Some(
                            pruned_unverified_nonce
                                .map_or(min_unverified, |prev| prev.min(min_unverified)),
                        );
                    }
                    continue;
                }
                Err(err) => return Err(err),
            };
            nonce_probes += 1;
            let prior_nonce = historical_deposit_nonce(&raw)?;
            let split_at =
                deposits.partition_point(|candidate| candidate.proposal.nonce <= prior_nonce);
            if split_at < deposits.len() {
                ranges.push((split + 1, end, &deposits[split_at..]));
            }
            if split_at > 0 {
                ranges.push((start, split, &deposits[..split_at]));
            }
            continue;
        }

        scan_deposit_logs_window(
            provider, inbox_address, confirmed_block, anchor, start, end, deposits, &mut result,
            &mut log_queries, &mut logs_examined,
        )
        .await?;
    }
    if let Some(unverified_nonce) = pruned_unverified_nonce {
        result.confirmed_nonce = result
            .confirmed_nonce
            .min(unverified_nonce.saturating_sub(1));
    }
    // Range queries are canonical by block number. Reject the whole view if
    // the confirmed anchor changed while locating and querying those ranges.
    if block_hash(provider, confirmed_block).await? != anchor {
        return Err(BridgeError::BaseBridgeQuery(
            "Base confirmed block changed during deposit reconciliation".into(),
        ));
    }
    tracing::debug!(
        target: "bridge.deposit.settlement",
        confirmed_block, confirmed_nonce = result.confirmed_nonce, eligible, nonce_probes, log_queries, logs_examined,
        receipts = result.receipts.len(),
        elapsed_us = started.elapsed().as_micros() as u64,
        "reconciled Base deposit receipts"
    );
    Ok(result)
}

#[async_trait]
impl DepositReceiptPort for BaseBridge {
    async fn confirm_deposit_receipt(
        &self,
        proposal: &NockDepositRequestData,
        tx_hash: B256,
    ) -> Result<Option<ConfirmedDepositReceipt>, BridgeError> {
        confirm_receipt(
            &self.provider(),
            self.inbox_contract_address(),
            self.deposit_confirmation_depth(),
            proposal,
            tx_hash,
        )
        .await
    }
}

#[async_trait]
impl BaseContractPort for BaseBridge {
    async fn submit_deposit(
        &self,
        submission: DepositSubmission,
    ) -> Result<DepositSubmissionResult, BridgeError> {
        BaseBridge::submit_deposit(self, submission).await
    }

    async fn get_last_deposit_nonce(&self) -> Result<u64, BridgeError> {
        BaseBridge::get_last_deposit_nonce(self).await
    }

    async fn get_confirmed_last_deposit_nonce(&self) -> Result<u64, BridgeError> {
        reconcile_receipts(
            &self.provider(),
            self.inbox_contract_address(),
            self.deposit_confirmation_depth(),
            &[],
        )
        .await
        .map(|reconciliation| reconciliation.confirmed_nonce)
    }

    async fn is_deposit_processed(&self, tx_id: &Tip5Hash) -> Result<bool, BridgeError> {
        BaseBridge::is_deposit_processed(self, tx_id).await
    }

    async fn reconcile_deposits(
        &self,
        candidates: &[DepositSettlementCandidate],
    ) -> Result<DepositReconciliation, BridgeError> {
        reconcile_receipts(
            &self.provider(),
            self.inbox_contract_address(),
            self.deposit_confirmation_depth(),
            candidates,
        )
        .await
    }
}

#[cfg(test)]
pub(crate) mod test_fixtures {
    use alloy::providers::RootProvider;
    use alloy::rpc::client::RpcClient;
    use alloy::rpc::types::Block;
    use alloy::transports::mock::Asserter;
    use serde_json::json;

    use super::*;

    pub(crate) const TEST_INBOX: Address = Address::new([0x31; 20]);
    pub(crate) const TEST_DEPTH: u64 = 3;

    pub(crate) struct TestBaseRpc {
        pub(crate) provider: DynProvider<Optimism>,
        pub(crate) replies: Asserter,
    }

    impl TestBaseRpc {
        pub(crate) fn new() -> Self {
            let replies = Asserter::new();
            let provider =
                RootProvider::<Optimism>::new(RpcClient::mocked(replies.clone())).erased();
            Self { provider, replies }
        }

        pub(crate) fn tip(&self, number: u64) {
            self.replies.push_success(&format!("{number:#x}"));
        }

        pub(crate) fn block(&self, number: u64, hash: B256) {
            let mut block: Block = Block::default();
            block.header.hash = hash;
            block.header.inner.number = number;
            self.replies.push_success(&block);
        }

        pub(crate) fn nonce(&self, nonce: u64) {
            let encoded = hex::encode(U256::from(nonce).to_be_bytes::<32>());
            self.replies.push_success(&format!("0x{encoded}"));
        }

        pub(crate) fn processed(&self, value: bool) {
            let encoded = hex::encode(U256::from(u64::from(value)).to_be_bytes::<32>());
            self.replies.push_success(&format!("0x{encoded}"));
        }

        pub(crate) fn receipt(&self, log: &Log) {
            self.replies.push_success(&json!({
                "blockHash": log.block_hash,
                "blockNumber": format!("{:#x}", log.block_number.expect("mined fixture")),
                "transactionHash": log.transaction_hash,
                "transactionIndex": "0x0",
                "from": Address::repeat_byte(1),
                "to": TEST_INBOX,
                "contractAddress": null,
                "cumulativeGasUsed": "0x5208",
                "gasUsed": "0x5208",
                "effectiveGasPrice": "0x1",
                "logs": [log],
                "logsBloom": alloy::primitives::Bloom::ZERO,
                "status": "0x1",
                "type": "0x2",
            }));
        }
    }

    #[async_trait]
    impl DepositReceiptPort for TestBaseRpc {
        async fn confirm_deposit_receipt(
            &self,
            proposal: &NockDepositRequestData,
            tx_hash: B256,
        ) -> Result<Option<ConfirmedDepositReceipt>, BridgeError> {
            confirm_receipt(&self.provider, TEST_INBOX, TEST_DEPTH, proposal, tx_hash).await
        }
    }

    pub(crate) fn deposit_log(
        proposal: &NockDepositRequestData,
        block_number: u64,
        block_hash: B256,
        tx_hash: B256,
    ) -> Log {
        let event = MessageInboxContract::DepositProcessed {
            txId: keccak256(proposal.tx_id.to_be_limb_bytes()),
            nameFirstHash: keccak256(proposal.name.first.to_be_limb_bytes()),
            recipient: Address::from(*proposal.recipient.as_bytes()),
            txIdFull: MessageInboxContract::Tip5Hash {
                limbs: proposal.tx_id.to_array(),
            },
            nameFirst: MessageInboxContract::Tip5Hash {
                limbs: proposal.name.first.to_array(),
            },
            nameLast: MessageInboxContract::Tip5Hash {
                limbs: proposal.name.last.to_array(),
            },
            amount: U256::from(proposal.amount) * U256::from(NOCK_BASE_PER_NICK),
            blockHeight: U256::from(proposal.block_height),
            asOf: MessageInboxContract::Tip5Hash {
                limbs: proposal.as_of.to_array(),
            },
            nonce: U256::from(proposal.nonce),
        };
        Log {
            inner: alloy::primitives::Log {
                address: TEST_INBOX,
                data: event.encode_log_data(),
            },
            block_hash: Some(block_hash),
            block_number: Some(block_number),
            transaction_hash: Some(tx_hash),
            transaction_index: Some(0),
            log_index: Some(0),
            ..Default::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use nockchain_types::v1::Name;

    use super::test_fixtures::*;
    use super::*;
    use crate::deposit::types::DepositId;
    use crate::shared::types::EthAddress;

    fn candidate(nonce: u64) -> DepositSettlementCandidate {
        let proposal = NockDepositRequestData {
            tx_id: Tip5Hash::try_from_limbs(&[nonce, 5, 7, 9, 11]).expect("based"),
            name: Name::new(
                Tip5Hash::try_from_limbs(&[nonce, 11, 12, 13, 14]).expect("based"),
                Tip5Hash::try_from_limbs(&[nonce, 15, 16, 17, 18]).expect("based"),
            ),
            recipient: EthAddress([0x41; 20]),
            amount: 64_000 + nonce,
            block_height: 100 + nonce,
            as_of: Tip5Hash::try_from_limbs(&[nonce, 19, 20, 21, 22]).expect("based"),
            nonce,
        };
        DepositSettlementCandidate {
            deposit_id: DepositId::from_effect_payload(&proposal),
            proposal_hash: proposal.compute_proposal_hash(),
            proposal,
        }
    }

    #[tokio::test]
    async fn receipt_waits_for_depth_and_rejects_an_orphaned_block() {
        let rpc = TestBaseRpc::new();
        let proposal = candidate(1).proposal;
        let block_hash = B256::repeat_byte(2);
        let tx_hash = B256::repeat_byte(3);
        let log = deposit_log(&proposal, 100, block_hash, tx_hash);

        rpc.receipt(&log);
        rpc.tip(102);
        assert_eq!(
            rpc.confirm_deposit_receipt(&proposal, tx_hash)
                .await
                .unwrap(),
            None
        );

        rpc.receipt(&log);
        rpc.tip(103);
        rpc.block(100, B256::repeat_byte(4));
        assert_eq!(
            rpc.confirm_deposit_receipt(&proposal, tx_hash)
                .await
                .unwrap(),
            None
        );

        rpc.receipt(&log);
        rpc.tip(103);
        rpc.block(100, block_hash);
        assert_eq!(
            rpc.confirm_deposit_receipt(&proposal, tx_hash)
                .await
                .unwrap(),
            Some(ConfirmedDepositReceipt {
                tx_hash,
                block_number: 100
            }),
        );
    }

    #[tokio::test]
    async fn reconciliation_matches_only_exact_events_in_historical_and_recent_windows() {
        let rpc = TestBaseRpc::new();
        let candidates = [candidate(1), candidate(2), candidate(3)];
        let anchor = B256::repeat_byte(7);
        let first_tx = B256::repeat_byte(8);
        let first_log = deposit_log(&candidates[0].proposal, 700, B256::repeat_byte(9), first_tx);
        let mut different_proposal = candidates[1].proposal.clone();
        different_proposal.amount += 1;
        let second_log = deposit_log(
            &different_proposal,
            1_999,
            B256::repeat_byte(10),
            B256::repeat_byte(11),
        );

        rpc.tip(2_003);
        rpc.block(2_000, anchor);
        rpc.nonce(2);
        rpc.nonce(1); // cursor at the start of the recent window
        rpc.nonce(0); // cursor in the earlier half of the historical interval
        rpc.replies.push_success(&[first_log]);
        rpc.replies.push_success(&[second_log]);
        rpc.block(2_000, anchor);

        let result = reconcile_receipts(&rpc.provider, TEST_INBOX, TEST_DEPTH, &candidates)
            .await
            .expect("canonical Base view");
        assert_eq!(result.confirmed_nonce, 2);
        assert_eq!(
            result.receipts.get(&candidates[0].proposal_hash),
            Some(&ConfirmedDepositReceipt {
                tx_hash: first_tx,
                block_number: 700
            }),
        );
        assert!(!result.receipts.contains_key(&candidates[1].proposal_hash));
        assert!(!result.receipts.contains_key(&candidates[2].proposal_hash));
    }

    #[tokio::test]
    async fn reconciliation_discards_a_changed_confirmed_view() {
        let rpc = TestBaseRpc::new();
        let candidates = [candidate(1)];
        let anchor = B256::repeat_byte(7);
        rpc.tip(103);
        rpc.block(100, anchor);
        rpc.nonce(1);
        rpc.replies.push_success(&[deposit_log(
            &candidates[0].proposal,
            100,
            anchor,
            B256::repeat_byte(8),
        )]);
        rpc.block(100, B256::repeat_byte(9));

        let err = reconcile_receipts(&rpc.provider, TEST_INBOX, TEST_DEPTH, &candidates)
            .await
            .expect_err("do not settle across changing Base views");
        assert!(err.to_string().contains("confirmed block changed"));
    }

    #[tokio::test]
    async fn reconciliation_waits_when_the_confirmed_height_precedes_inbox_deployment() {
        let rpc = TestBaseRpc::new();
        rpc.tip(103);
        rpc.block(100, B256::repeat_byte(1));
        rpc.replies.push_success(&"0x");
        let result = reconcile_receipts(&rpc.provider, TEST_INBOX, TEST_DEPTH, &[candidate(1)])
            .await
            .expect("no contract yet on the confirmed view");
        assert_eq!(result.confirmed_nonce, 0);
        assert!(result.receipts.is_empty());
    }

    #[tokio::test]
    #[ignore = "fixed workload for comparing deposit reconciliation work"]
    async fn fixed_deposit_reconciliation_workload() {
        const DEPOSITS: u64 = 256;
        const BASE_FIRST: u64 = 10_001;
        const ANCHOR_HEIGHT: u64 = 10_300;
        let candidates: Vec<_> = (1..=DEPOSITS).map(candidate).collect();
        let logs: Vec<_> = candidates
            .iter()
            .map(|candidate| {
                let nonce = candidate.proposal.nonce;
                deposit_log(
                    &candidate.proposal,
                    BASE_FIRST + nonce - 1,
                    B256::repeat_byte(2),
                    keccak256(nonce.to_be_bytes()),
                )
            })
            .collect();
        let anchor = B256::repeat_byte(1);
        for _ in 0..4 {
            let rpc = TestBaseRpc::new();
            rpc.tip(ANCHOR_HEIGHT + TEST_DEPTH);
            rpc.block(ANCHOR_HEIGHT, anchor);
            rpc.nonce(DEPOSITS);
            rpc.nonce(0);
            for chunk in logs.chunks(DEPOSIT_LOG_TOPIC_LIMIT) {
                rpc.replies.push_success(&chunk);
            }
            rpc.block(ANCHOR_HEIGHT, anchor);

            let replies_before = rpc.replies.read_q().len();
            let started = Instant::now();
            let result = reconcile_receipts(&rpc.provider, TEST_INBOX, TEST_DEPTH, &candidates)
                .await
                .expect("fixed Base fixture");
            let elapsed = started.elapsed();
            let rpc_calls = replies_before - rpc.replies.read_q().len();
            assert_eq!(result.confirmed_nonce, DEPOSITS);
            assert_eq!(result.receipts.len(), DEPOSITS as usize);
            for candidate in &candidates {
                let nonce = candidate.proposal.nonce;
                assert_eq!(
                    result.receipts[&candidate.proposal_hash],
                    ConfirmedDepositReceipt {
                        tx_hash: keccak256(nonce.to_be_bytes()),
                        block_number: BASE_FIRST + nonce - 1,
                    },
                );
            }
            println!(
                "deposits={DEPOSITS} confirmed_block={ANCHOR_HEIGHT} rpc_calls={rpc_calls} reconciliation_us={}",
                elapsed.as_micros(),
            );
        }
    }

    #[tokio::test]
    async fn reconcile_falls_back_to_block_number_when_eip1898_block_hash_unsupported() {
        let rpc = TestBaseRpc::new();
        let entry = candidate(1);
        let anchor = B256::repeat_byte(0x11);
        let tx_hash = B256::repeat_byte(0x22);
        let log = deposit_log(&entry.proposal, 500, anchor, tx_hash);

        rpc.tip(500 + TEST_DEPTH);
        rpc.block(500, anchor);
        rpc.replies
            .push_failure_msg("invalid params: EIP-1898 block hash unsupported");
        rpc.nonce(1);
        rpc.replies.push_success(&vec![log]);
        rpc.block(500, anchor);

        let result = reconcile_receipts(
            &rpc.provider,
            TEST_INBOX,
            TEST_DEPTH,
            std::slice::from_ref(&entry),
        )
        .await
        .expect("block-number fallback should succeed");
        assert_eq!(result.confirmed_nonce, 1);
        assert_eq!(
            result.receipts.get(&entry.proposal_hash),
            Some(&ConfirmedDepositReceipt {
                tx_hash,
                block_number: 500,
            })
        );
    }

    #[tokio::test]
    async fn reconcile_falls_back_to_recent_logs_when_historical_state_is_pruned() {
        let rpc = TestBaseRpc::new();
        let entry = candidate(1);
        let anchor = B256::repeat_byte(0x31);
        let tx_hash = B256::repeat_byte(0x32);
        let log = deposit_log(&entry.proposal, 2_450, B256::repeat_byte(0x33), tx_hash);

        rpc.tip(2_500 + TEST_DEPTH);
        rpc.block(2_500, anchor);
        rpc.nonce(1);
        rpc.replies
            .push_failure_msg("missing trie node: historical state is not available");
        rpc.replies.push_success(&vec![log]);
        rpc.block(2_500, anchor);

        let result = reconcile_receipts(
            &rpc.provider,
            TEST_INBOX,
            TEST_DEPTH,
            std::slice::from_ref(&entry),
        )
        .await
        .expect("pruned-state log fallback should settle recent deposit");
        assert_eq!(result.confirmed_nonce, 1);
        assert_eq!(
            result.receipts.get(&entry.proposal_hash),
            Some(&ConfirmedDepositReceipt {
                tx_hash,
                block_number: 2_450,
            })
        );
    }

    #[tokio::test]
    async fn reconcile_splits_log_range_when_provider_rejects_large_window() {
        let rpc = TestBaseRpc::new();
        let entry = candidate(1);
        let anchor = B256::repeat_byte(0x41);
        let tx_hash = B256::repeat_byte(0x42);
        let log = deposit_log(&entry.proposal, 420, B256::repeat_byte(0x43), tx_hash);

        rpc.tip(500 + TEST_DEPTH);
        rpc.block(500, anchor);
        rpc.nonce(1);
        // Full 0..=500 fails with block-range limit -> splits into (0..=250) then (251..=500).
        rpc.replies
            .push_failure_msg("eth_getLogs max block range exceeded");
        rpc.replies.push_success(&Vec::<Log>::new());
        rpc.replies.push_success(&vec![log]);
        rpc.block(500, anchor);

        let result = reconcile_receipts(
            &rpc.provider,
            TEST_INBOX,
            TEST_DEPTH,
            std::slice::from_ref(&entry),
        )
        .await
        .expect("adaptive log range split should succeed");
        assert_eq!(result.confirmed_nonce, 1);
        assert_eq!(
            result.receipts.get(&entry.proposal_hash),
            Some(&ConfirmedDepositReceipt {
                tx_hash,
                block_number: 420,
            })
        );
        assert!(!is_log_range_too_large_error(
            &BridgeError::BaseBridgeQuery("rate limit exceeded (HTTP 429)".into())
        ));
        assert!(!is_log_range_too_large_error(
            &BridgeError::BaseBridgeQuery("compute units per second capacity exceeded".into())
        ));
    }

    #[test]
    fn pruned_state_matcher_recognizes_pbss_variants() {
        assert!(is_pruned_historical_state_error(&BridgeError::BaseBridgeQuery(
            "execution reverted: state 0xdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef is not available".into()
        )));
        assert!(is_pruned_historical_state_error(
            &BridgeError::BaseBridgeQuery("state history is not available".into())
        ));
        assert!(!is_pruned_historical_state_error(
            &BridgeError::BaseBridgeQuery("upstream service not available".into())
        ));
        assert!(!is_pruned_historical_state_error(
            &BridgeError::BaseBridgeQuery("connection state: service not available".into())
        ));
    }

    #[tokio::test]
    async fn confirmed_block_pruned_preserves_nonce_gap_when_unprocessed() {
        let rpc = TestBaseRpc::new();
        let entry = candidate(5);
        let anchor = B256::repeat_byte(0x51);
        let tip_hash = B256::repeat_byte(0x52);

        rpc.tip(10_000 + TEST_DEPTH);
        rpc.block(10_000, anchor);
        // PBSS error at confirmed_block (300 blocks behind tip on real Base).
        rpc.replies.push_failure_msg(
            "state 0x1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef is not available",
        );
        // Reconstruct confirmed cursor from tip + unconfirmed logs on (confirmed_block+1..=tip).
        rpc.block(10_000 + TEST_DEPTH, tip_hash);
        rpc.nonce(5);
        rpc.replies.push_success(&Vec::<Log>::new()); // zero unconfirmed logs -> exact confirmed_nonce = 5
                                                      // 4 recent fallback windows (1,000 blocks each) find no log for candidate(5).
        for _ in 0..PRUNED_FALLBACK_LOG_WINDOWS {
            rpc.replies.push_success(&Vec::<Log>::new());
        }
        // processedDeposits(tx_id_5) at tip returns false -> genuine unsettled nonce gap!
        rpc.processed(false);
        // Re-verify anchor and tip hashes.
        rpc.block(10_000, anchor);
        rpc.block(10_000 + TEST_DEPTH, tip_hash);

        let result = reconcile_receipts(
            &rpc.provider,
            TEST_INBOX,
            TEST_DEPTH,
            std::slice::from_ref(&entry),
        )
        .await
        .expect("pruned confirmed-block reconciliation should preserve nonce gap");
        assert_eq!(result.confirmed_nonce, 5);
        assert!(result.receipts.is_empty());
    }

    #[tokio::test]
    async fn split_pruned_deep_scans_and_settles_deposit_older_than_recent_windows() {
        let rpc = TestBaseRpc::new();
        let entry = candidate(1);
        let anchor = B256::repeat_byte(0x61);
        let tx_hash = B256::repeat_byte(0x62);
        // Settled 12,000 blocks ago (outside the 4,000-block recent window, inside deep scan).
        let old_log = deposit_log(&entry.proposal, 8_000, B256::repeat_byte(0x63), tx_hash);

        rpc.tip(20_000 + TEST_DEPTH);
        rpc.block(20_000, anchor);
        rpc.nonce(1); // confirmed_block state succeeds
        rpc.replies
            .push_failure_msg("state history is not available"); // split=19_000 is pruned
                                                                 // 4 recent fallback windows (16_001..=20_000) miss block 8_000.
        for _ in 0..PRUNED_FALLBACK_LOG_WINDOWS {
            rpc.replies.push_success(&Vec::<Log>::new());
        }
        // processedDeposits(tx_id_1) at tip confirms it WAS processed on Base.
        rpc.processed(true);
        // First deep window (6_001..=16_000) finds the receipt at block 8_000!
        rpc.replies.push_success(&vec![old_log]);
        rpc.block(20_000, anchor);

        let result = reconcile_receipts(
            &rpc.provider,
            TEST_INBOX,
            TEST_DEPTH,
            std::slice::from_ref(&entry),
        )
        .await
        .expect("deep pruned fallback should settle older processed deposit");
        assert_eq!(result.confirmed_nonce, 1);
        assert_eq!(
            result.receipts.get(&entry.proposal_hash),
            Some(&ConfirmedDepositReceipt {
                tx_hash,
                block_number: 8_000,
            })
        );
    }

    #[tokio::test]
    async fn confirmed_block_pruned_clamps_confirmed_nonce_with_unconfirmed_deposit() {
        let rpc = TestBaseRpc::new();
        let old_entry = candidate(10);
        let recent_entry = candidate(99);
        let unconfirmed_entry = candidate(100);
        let confirmed_block = 200_000;
        let tip = confirmed_block + TEST_DEPTH;
        let anchor = B256::repeat_byte(0x71);
        let tip_hash = B256::repeat_byte(0x72);
        let recent_tx_hash = B256::repeat_byte(0x73);
        let unconfirmed_log = deposit_log(
            &unconfirmed_entry.proposal,
            confirmed_block + 1,
            B256::repeat_byte(0x74),
            B256::repeat_byte(0x75),
        );
        let recent_log = deposit_log(
            &recent_entry.proposal,
            confirmed_block - 100,
            B256::repeat_byte(0x76),
            recent_tx_hash,
        );

        rpc.tip(tip);
        rpc.block(confirmed_block, anchor);
        rpc.replies.push_failure_msg(
            "state 0x1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef is not available",
        );
        rpc.block(tip, tip_hash);
        rpc.nonce(100);
        // Unconfirmed deposit at nonce 100 makes exact_confirmed_nonce = false.
        rpc.replies.push_success(&vec![unconfirmed_log]);
        // First recent window finds candidate(99); remaining 3 recent windows miss candidate(10).
        rpc.replies.push_success(&vec![recent_log]);
        for _ in 1..PRUNED_FALLBACK_LOG_WINDOWS {
            rpc.replies.push_success(&Vec::<Log>::new());
        }
        // candidate(10) IS processed on Base, but older than the 164k-block scan.
        rpc.processed(true);
        for _ in 0..PRUNED_DEEP_FALLBACK_LOG_WINDOWS {
            rpc.replies.push_success(&Vec::<Log>::new());
        }
        rpc.block(confirmed_block, anchor);
        rpc.block(tip, tip_hash);

        let result = reconcile_receipts(
            &rpc.provider,
            TEST_INBOX,
            TEST_DEPTH,
            &[old_entry.clone(), recent_entry.clone()],
        )
        .await
        .expect("pruned reconciliation with unconfirmed deposit should clamp below old unverified nonce");
        assert_eq!(
            result.receipts.get(&recent_entry.proposal_hash),
            Some(&ConfirmedDepositReceipt {
                tx_hash: recent_tx_hash,
                block_number: confirmed_block - 100,
            })
        );
        assert!(!result.receipts.contains_key(&old_entry.proposal_hash));
        // Must clamp to 9 (10 - 1) rather than 99 so nonce 10 does not trigger a false gap.
        assert_eq!(result.confirmed_nonce, 9);
    }

    #[tokio::test]
    async fn confirmed_block_pruned_skips_unconfirmed_tx_id_and_preserves_gap() {
        let rpc = TestBaseRpc::new();
        let diverged_candidate = candidate(5);
        let settled_candidate = candidate(6);
        let confirmed_block = 200_000;
        let tip = confirmed_block + TEST_DEPTH;
        let anchor = B256::repeat_byte(0x81);
        let tip_hash = B256::repeat_byte(0x82);
        let settled_tx_hash = B256::repeat_byte(0x83);

        // Same tx_id as candidate(5), but submitted unconfirmed at nonce 7.
        let mut unconfirmed_proposal = diverged_candidate.proposal.clone();
        unconfirmed_proposal.nonce = 7;
        let unconfirmed_log = deposit_log(
            &unconfirmed_proposal,
            confirmed_block + 1,
            B256::repeat_byte(0x84),
            B256::repeat_byte(0x85),
        );
        let settled_log = deposit_log(
            &settled_candidate.proposal,
            confirmed_block - 10,
            B256::repeat_byte(0x86),
            settled_tx_hash,
        );

        rpc.tip(tip);
        rpc.block(confirmed_block, anchor);
        rpc.replies
            .push_failure_msg("state history is not available");
        rpc.block(tip, tip_hash);
        rpc.nonce(7);
        rpc.replies.push_success(&vec![unconfirmed_log]);
        // First recent window settles candidate(6); remaining 3 recent windows miss candidate(5).
        rpc.replies.push_success(&vec![settled_log]);
        for _ in 1..PRUNED_FALLBACK_LOG_WINDOWS {
            rpc.replies.push_success(&Vec::<Log>::new());
        }
        // Zero processedDeposits calls and zero deep-scan log queries should occur because
        // candidate(5)'s tx_id was already observed in unconfirmed (confirmed_block, tip] logs.
        rpc.block(confirmed_block, anchor);
        rpc.block(tip, tip_hash);

        let result = reconcile_receipts(
            &rpc.provider,
            TEST_INBOX,
            TEST_DEPTH,
            &[diverged_candidate.clone(), settled_candidate.clone()],
        )
        .await
        .expect("unconfirmed tx_id must not trigger deep scan or mask real gap");
        assert_eq!(
            result.receipts.get(&settled_candidate.proposal_hash),
            Some(&ConfirmedDepositReceipt {
                tx_hash: settled_tx_hash,
                block_number: confirmed_block - 10,
            })
        );
        assert!(!result
            .receipts
            .contains_key(&diverged_candidate.proposal_hash));
        // confirmed_nonce stays 6 (not clamped to 4), preserving gap detection for nonce 5.
        assert_eq!(result.confirmed_nonce, 6);
    }

    #[tokio::test]
    async fn split_pruned_processed_deposits_falls_back_from_block_hash_to_number() {
        let rpc = TestBaseRpc::new();
        let entry = candidate(1);
        let anchor = B256::repeat_byte(0x91);
        let tx_hash = B256::repeat_byte(0x92);
        let old_log = deposit_log(&entry.proposal, 8_000, B256::repeat_byte(0x93), tx_hash);

        rpc.tip(20_000 + TEST_DEPTH);
        rpc.block(20_000, anchor);
        rpc.nonce(1);
        rpc.replies
            .push_failure_msg("state history is not available");
        for _ in 0..PRUNED_FALLBACK_LOG_WINDOWS {
            rpc.replies.push_success(&Vec::<Log>::new());
        }
        // Simulate RPC rejecting EIP-1898 block hash on processedDeposits(tx_id),
        // then succeeding on BlockId::number(confirmed_block).
        rpc.replies
            .push_failure_msg("invalid params: unsupported block hash in eth_call");
        rpc.processed(true);
        rpc.replies.push_success(&vec![old_log]);
        rpc.block(20_000, anchor);

        let result = reconcile_receipts(
            &rpc.provider,
            TEST_INBOX,
            TEST_DEPTH,
            std::slice::from_ref(&entry),
        )
        .await
        .expect("split pruned processedDeposits should fall back to confirmed block number");
        assert_eq!(result.confirmed_nonce, 1);
        assert_eq!(
            result.receipts.get(&entry.proposal_hash),
            Some(&ConfirmedDepositReceipt {
                tx_hash,
                block_number: 8_000,
            })
        );
    }
}
