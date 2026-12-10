#![allow(clippy::doc_overindented_list_items)]
// Allow architectural patterns that would be disruptive to change
#![allow(clippy::io_other_error)]
#![allow(clippy::redundant_closure)]
#![allow(clippy::unnecessary_fallible_conversions)]
#![allow(clippy::result_large_err)]
#![allow(clippy::empty_line_after_doc_comments)]
#![allow(clippy::unnecessary_lazy_evaluations)]
#![allow(clippy::too_many_arguments)]
#![allow(clippy::unused_enumerate_index)]
#![allow(clippy::option_as_ref_cloned)]
#![cfg_attr(test, allow(clippy::unwrap_used))]

mod command;
mod connection;
mod create_tx;
mod error;
mod recipient;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use clap::Parser;
#[cfg(test)]
use command::TimelockRangeCli;
use command::{
    ClientType, CommandNoun, Commands, NoteSelectionStrategyCli, WalletCli, WatchSubcommand,
};
use kernels_open_wallet::KERNEL;
use nockapp::driver::*;
use nockapp::drivers::one_punch::OnePunchWire;
use nockapp::kernel::boot::{self, NockStackSize};
use nockapp::noun::slab::{NockJammer, NounSlab};
use nockapp::utils::bytes::Byts;
use nockapp::utils::make_tas;
use nockapp::wire::{SystemWire, Wire};
use nockapp::{
    exit_driver, file_driver, markdown_driver, one_punch_driver, system_data_dir, CrownError,
    NockApp, NockAppError, ToBytesExt,
};
use nockapp_grpc::pb::common::v1::Base58Hash as PbBase58Hash;
use nockapp_grpc::pb::public::v2::transaction_accepted_response;
use nockapp_grpc::{private_nockapp, public_nockchain};
use nockchain_types::common::{Hash, SchnorrPubkey, TimelockRangeAbsolute, TimelockRangeRelative};
use nockchain_types::tx_engine::common::Name;
use nockchain_types::tx_engine::v1::tx::{LockPrimitive, SpendCondition};
use nockchain_types::{default_fakenet_blockchain_constants, v0, v1};
use nockvm::jets::cold::Nounable;
use nockvm::noun::{Atom, Cell, IndirectAtom, Noun, NounAllocator, D, NO, SIG, T, YES};
use noun_serde::prelude::*;
use noun_serde::NounDecodeError;
use recipient::{
    multisig_lock_from_participants, multisig_refund_output_template, nocks_to_nicks,
    planner_recipient_outputs, planner_refund_output_template, recipient_tokens_to_specs,
    to_amount_pairs_to_tokens, MultisigLockContext, RecipientSpec, RecipientSpecToken,
};
use termimad::MadSkin;
use tokio::fs as tokio_fs;
use tracing::{error, info, warn};
use wallet_tx_builder::adapter::{
    normalize_balance_pages, NormalizeSnapshotError, NormalizedSnapshot, SnapshotConsistencyError,
};
use wallet_tx_builder::lock_resolver::{
    LockMatcher, LockResolution, LockResolutionSource, LockRootLockMatcher, ResolveLockRequest,
};
use wallet_tx_builder::planner::{plan_create_tx, PlanError};
use wallet_tx_builder::types::{
    CandidateVersionPolicy, ChainContext, PlanRequest, SelectionMode, SelectionOrder,
};
use zeroize::Zeroizing;
use zkvm_jetpack::hot::produce_prover_hot_state;

use crate::public_nockchain::v2::client::BalanceRequest;

fn multisig_batch_driver(pokes: Vec<NounSlab>) -> IODriverFn {
    make_driver(|handle| async move {
        for poke in pokes {
            match handle.poke(OnePunchWire::Poke.to_wire(), poke).await? {
                PokeResult::Ack => {}
                PokeResult::Nack => {
                    let _ = handle.exit.exit(1).await;
                    return Err(NockAppError::PokeFailed);
                }
            }
        }

        handle.exit.exit(0).await?;
        Ok(())
    })
}

// Kernel effects own successful exit status. Transport rejection must also
// terminate the one-shot key operation instead of leaving its consumer alive.
fn key_material_driver(poke: NounSlab) -> IODriverFn {
    make_driver(|handle| async move {
        match handle.poke(OnePunchWire::Poke.to_wire(), poke).await {
            Ok(PokeResult::Ack) => Ok(()),
            Ok(PokeResult::Nack) => {
                handle.exit.exit(1).await?;
                Err(NockAppError::PokeFailed)
            }
            Err(err) => {
                handle.exit.exit(1).await?;
                Err(err)
            }
        }
    })
}

/// Merges the ergonomic `--to` recipient pairs into the explicit `--recipient`
/// tokens and resolves the effective fee to nicks.
///
/// Each `--to` pairs with one amount, given either as `--amount` (whole nocks)
/// or `--amount-nicks` (raw nicks); the two are mutually exclusive (clap-
/// enforced). Amounts are resolved to nicks and built into p2pkh recipient
/// tokens identical to the `--recipient` JSON form, appended after any explicit
/// `--recipient` outputs so output order is preserved. The fee is `--fee`
/// (converted from whole nocks) when present, otherwise the raw `--fee-nicks`
/// value; those two are likewise mutually exclusive.
fn resolve_ergonomic_outputs_and_fee(
    recipients: &[RecipientSpecToken],
    to: &[String],
    amounts_nocks: &[u64],
    amounts_nicks: &[u64],
    bridge_deposit_nocks: Option<u64>,
    to_evm_address: Option<&str>,
    fee_nocks: Option<u64>,
    fee_nicks: Option<u64>,
) -> Result<(Vec<RecipientSpec>, Option<u64>), NockAppError> {
    // Resolve the paired --to amounts to nicks. --amount (nocks) and
    // --amount-nicks (nicks) are mutually exclusive; convert whichever was
    // supplied. When neither is present, the empty vec drives the pairing check
    // in to_amount_pairs_to_tokens (which errors if --to was given without an
    // amount).
    let amounts_in_nicks: Vec<u64> = if !amounts_nicks.is_empty() {
        amounts_nicks.to_vec()
    } else {
        amounts_nocks
            .iter()
            .map(|&n| nocks_to_nicks(n))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| NockAppError::from(CrownError::Unknown(e)))?
    };

    let mut tokens = recipients.to_vec();
    let ergonomic = to_amount_pairs_to_tokens(to, &amounts_in_nicks)
        .map_err(|e| NockAppError::from(CrownError::Unknown(e)))?;
    tokens.extend(ergonomic);

    // Ergonomic bridge deposit: --bridge-deposit <nocks> paired with
    // --to-evm-address builds a single bridge-deposit output at the canonical
    // bridge lock root (clap enforces the two flags are used together).
    match (bridge_deposit_nocks, to_evm_address) {
        (Some(nocks), Some(evm_address)) => {
            let amount =
                nocks_to_nicks(nocks).map_err(|e| NockAppError::from(CrownError::Unknown(e)))?;
            tokens.push(RecipientSpecToken::BridgeDeposit {
                root: None,
                evm_address: evm_address.to_string(),
                amount,
            });
        }
        (None, None) => {}
        _ => {
            return Err(NockAppError::from(CrownError::Unknown(
                "--bridge-deposit and --to-evm-address must be used together".into(),
            )));
        }
    }

    let recipient_specs = recipient_tokens_to_specs(tokens)?;

    let effective_fee = match fee_nocks {
        Some(nocks) => {
            Some(nocks_to_nicks(nocks).map_err(|e| NockAppError::from(CrownError::Unknown(e)))?)
        }
        None => fee_nicks,
    };
    Ok((recipient_specs, effective_fee))
}

#[tokio::main]
async fn main() -> Result<(), NockAppError> {
    rustls::crypto::aws_lc_rs::default_provider()
        .install_default()
        .expect("default provider already set elsewhere");

    let mut cli = WalletCli::parse();
    // Use a smaller stack size for the wallet
    cli.boot.stack_size = NockStackSize::Tiny;
    boot::init_default_tracing(&cli.boot.clone()); // Init tracing early

    if let Commands::TxAccepted { tx_id } = &cli.command {
        return run_transaction_accepted(&cli.connection, tx_id).await;
    }

    if let Commands::TxStatus {
        tx_id,
        wait,
        timeout_secs,
    } = &cli.command
    {
        return run_tx_status(&cli.connection, tx_id, *wait, *timeout_secs).await;
    }

    let prover_hot_state = produce_prover_hot_state();
    let data_dir = wallet_data_dir().await?;

    let kernel = boot::setup(
        KERNEL,
        cli.boot.clone(),
        prover_hot_state.as_slice(),
        "wallet",
        Some(data_dir),
    )
    .await
    .map_err(|e| CrownError::Unknown(format!("Kernel setup failed: {}", e)))?;

    let mut wallet = Wallet::new(kernel);
    let mut synced_snapshot_for_planner: Option<NormalizedSnapshot> = None;
    // Set by a notes-CSV-backed create-tx run so spent notes are removed from
    // the CSV after the transaction is successfully created.
    let mut csv_reservation: Option<create_tx::CsvNoteReservation> = None;

    if cli.fakenet {
        wallet
            .set_fakenet_with_overrides(cli.fakenet_v1_phase, cli.fakenet_bythos_phase)
            .await?;
    }
    // Booting proceeds regardless of the detected fakenet flag when
    // --fakenet is not passed; command handlers gate fakenet-only behavior.

    if let Commands::Watch {
        subcommand:
            WatchSubcommand::MultisigBatch {
                threshold,
                manifest,
            },
    } = &cli.command
    {
        let pokes = Wallet::load_multisig_watch_manifest_pokes(*threshold, manifest)?;
        let imported_count = pokes.len();
        wallet.app.add_io_driver(multisig_batch_driver(pokes)).await;

        match wallet.app.run().await {
            Ok(_) => {
                println!(
                    "Imported {} multisig watch entries from {}",
                    imported_count, manifest
                );
                return Ok(());
            }
            Err(e) => {
                error!("Command failed: {}", e);
                return Err(e);
            }
        }
    }

    if let Commands::DeriveChildBatch {
        start_index,
        count,
        hardened,
        label_prefix,
        out,
    } = &cli.command
    {
        let derived = wallet
            .derive_child_batch(*start_index, *count, *hardened, label_prefix)
            .await?;
        let csv = derived
            .iter()
            .map(|(index, address)| format!("{index},{address}\n"))
            .collect::<String>();

        if let Some(out_path) = out {
            fs::write(out_path, &csv).map_err(|e| {
                CrownError::Unknown(format!(
                    "Failed to write derived child address CSV to {}: {}",
                    out_path, e
                ))
            })?;
            println!(
                "Derived {} child addresses into {}",
                derived.len(),
                out_path
            );
        } else {
            print!("{csv}");
            io::stdout()
                .flush()
                .map_err(|e| CrownError::Unknown(format!("Failed to flush stdout: {}", e)))?;
        }

        return Ok(());
    }

    let requires_sync = match &cli.command {
        // Commands that DON'T need syncing either because they don't sync
        // or they don't interact with the chain
        Commands::Keygen
        | Commands::DeriveChild { .. }
        | Commands::RecoverChild { .. }
        | Commands::DeriveChildBatch { .. }
        | Commands::ImportKeys { .. }
        | Commands::ExportKeys
        | Commands::SignMessage { .. }
        | Commands::VerifyMessage { .. }
        | Commands::SignHash { .. }
        | Commands::VerifyHash { .. }
        | Commands::ExportMasterPubkey
        | Commands::ImportMasterPubkey { .. }
        | Commands::ListActiveAddresses
        | Commands::SetActiveMasterAddress { .. }
        | Commands::ListMasterAddresses
        | Commands::ShowSeedphrase
        | Commands::ShowMasterZPub
        | Commands::ShowMasterZPrv
        | Commands::ShowMasterPrv
        | Commands::ShowKeyTree { .. }
        | Commands::ShowTx { .. }
        | Commands::SignMultisigTx { .. }
        | Commands::Watch { .. }
        | Commands::TxAccepted { .. }
        | Commands::TxStatus { .. } => false,

        // Creating a tx from a notes CSV deliberately skips the network
        // download: candidate selection comes from the CSV and the note data
        // comes from the wallet's already-synced local state.
        Commands::CreateTx {
            notes_csv: Some(_), ..
        }
        | Commands::CreateMultisigTx {
            notes_csv: Some(_), ..
        } => false,

        // All other commands DO need sync
        _ => true,
    };

    let mut poke = match &cli.command {
        Commands::Keygen => {
            let mut entropy = [0u8; 32];
            let mut salt = [0u8; 16];
            getrandom::fill(&mut entropy).map_err(|e| CrownError::Unknown(e.to_string()))?;
            getrandom::fill(&mut salt).map_err(|e| CrownError::Unknown(e.to_string()))?;
            Wallet::keygen(&entropy, &salt)
        }
        Commands::DeriveChild {
            index,
            hardened,
            label,
        } => Wallet::derive_child(*index, *hardened, label),
        Commands::RecoverChild {
            index,
            hardened,
            key_file,
        } => {
            let retained = Wallet::read_extended_key_file(key_file)?;
            Wallet::recover_child(*index, *hardened, retained.trim())
        }
        Commands::DeriveChildBatch { .. } => {
            unreachable!("derive-child-batch handled earlier")
        }
        Commands::SignMessage {
            message,
            message_file,
            message_pos,
            index,
            hardened,
        } => {
            let bytes = if let Some(m) = message.clone().or(message_pos.clone()) {
                m.as_bytes().to_vec()
            } else if let Some(path) = message_file {
                fs::read(path).map_err(|e| {
                    CrownError::Unknown(format!("Failed to read message file: {}", e))
                })?
            } else {
                return Err(CrownError::Unknown(
                    "either --message or --message-file must be provided".into(),
                )
                .into());
            };
            Wallet::sign_message(&bytes, *index, *hardened)
        }
        Commands::SignHash {
            hash_b58,
            index,
            hardened,
        } => Wallet::sign_hash(hash_b58, *index, *hardened),
        Commands::VerifyMessage {
            message,
            message_file,
            message_pos,
            signature_path,
            signature_pos,
            pubkey,
            pubkey_pos,
        } => {
            let msg_bytes = if let Some(m) = message.clone().or(message_pos.clone()) {
                m.as_bytes().to_vec()
            } else if let Some(path) = message_file {
                fs::read(path).map_err(|e| {
                    CrownError::Unknown(format!("Failed to read message file: {}", e))
                })?
            } else {
                return Err(CrownError::Unknown(
                    "either --message or --message-file must be provided".into(),
                )
                .into());
            };
            let sig_path = signature_path
                .clone()
                .or(signature_pos.clone())
                .ok_or_else(|| {
                    NockAppError::from(CrownError::Unknown(
                        "--signature or SIGNATURE_FILE positional is required".into(),
                    ))
                })?;
            let pk_b58 = pubkey.clone().or(pubkey_pos.clone()).ok_or_else(|| {
                NockAppError::from(CrownError::Unknown(
                    "--pubkey or PUBKEY positional is required".into(),
                ))
            })?;

            let sig_bytes = fs::read(sig_path)
                .map_err(|e| CrownError::Unknown(format!("Failed to read signature: {}", e)))?;
            Wallet::verify_message(&msg_bytes, &sig_bytes, &pk_b58)
        }
        Commands::VerifyHash {
            hash_b58,
            signature_path,
            signature_pos,
            pubkey,
            pubkey_pos,
        } => {
            let sig_path = signature_path
                .clone()
                .or(signature_pos.clone())
                .ok_or_else(|| {
                    NockAppError::from(CrownError::Unknown(
                        "--signature or SIGNATURE_FILE positional is required".into(),
                    ))
                })?;
            let pk_b58 = pubkey.clone().or(pubkey_pos.clone()).ok_or_else(|| {
                NockAppError::from(CrownError::Unknown(
                    "--pubkey or PUBKEY positional is required".into(),
                ))
            })?;
            let sig_bytes = fs::read(sig_path)
                .map_err(|e| CrownError::Unknown(format!("Failed to read signature: {}", e)))?;
            Wallet::verify_hash(hash_b58, &sig_bytes, &pk_b58)
        }
        Commands::ImportKeys {
            file,
            key,
            key_file,
            seedphrase,
            version,
        } => {
            if let Some(file_path) = file {
                Wallet::import_keys(file_path)
            } else if let Some(extended_key) = key {
                Wallet::import_extended(extended_key)
            } else if let Some(path) = key_file {
                let extended_key = Wallet::read_extended_key_file(path)?;
                Wallet::import_extended_checked(extended_key.trim())
            } else if *seedphrase {
                let version = version.ok_or_else(|| {
                    NockAppError::from(CrownError::Unknown(
                        "--version is required when using --seedphrase".into(),
                    ))
                })?;
                // Both the prompted phrase and its normalized copy are wiped
                // on drop. `split_whitespace` borrows `seed`, so no further
                // heap copy of the phrase escapes this scope.
                let seed =
                    Zeroizing::new(rpassword::prompt_password("Seed phrase: ").map_err(|err| {
                        NockAppError::from(CrownError::Unknown(format!(
                            "Failed to read seed phrase: {err}"
                        )))
                    })?);
                // normalize seedphrase to have exactly one space between words
                let normalized_seed = normalize_seed_phrase(&seed);
                Wallet::import_seed_phrase(&normalized_seed, version)
            } else {
                return Err(CrownError::Unknown(
                    "One of --file, --key, --key-file, or --seedphrase must be provided for import-keys".to_string(),
                )
                .into());
            }
        }
        Commands::Watch { subcommand } => match subcommand {
            WatchSubcommand::Address { address } => match normalize_watch_address(address.clone())?
            {
                Some(normalized) => Wallet::watch_address(&normalized),
                None => {
                    return Err(
                        CrownError::Unknown("Invalid watch identifier provided".into()).into(),
                    );
                }
            },
            WatchSubcommand::Pubkey { pubkey } => match normalize_watch_address(pubkey.clone())? {
                Some(normalized) => Wallet::watch_address(&normalized),
                None => {
                    return Err(CrownError::Unknown("Invalid pubkey provided".into()).into());
                }
            },
            //WatchSubcommand::FirstName { first_name } => {
            //    match normalize_first_name(first_name.clone())? {
            //        Some(name) => Wallet::watch_first_name(&name),
            //        None => {
            //            return Err(
            //                CrownError::Unknown("Invalid first name provided".into()).into()
            //            );
            //        }
            //    }
            //}
            WatchSubcommand::Multisig {
                threshold,
                participants,
            } => Wallet::watch_multisig(*threshold, participants),
            WatchSubcommand::MultisigBatch { .. } => {
                unreachable!("multisig batch watch handled earlier")
            }
        },
        Commands::ExportKeys => Wallet::export_keys(),
        Commands::ListNotes => Wallet::list_notes(),
        Commands::ListNotesByAddress { address } => {
            if let Some(pk) = address {
                Wallet::list_notes_by_address(pk)
            } else {
                return Err(CrownError::Unknown("Address is required".into()).into());
            }
        }
        Commands::ListNotesByAddressCsv { address } => Wallet::list_notes_by_address_csv(address),
        Commands::ListNotesByMultisigCsv { first_name } => {
            Wallet::list_notes_by_multisig_csv(first_name)
        }
        Commands::ShowBalanceMultisig { first_name } => Wallet::show_balance_multisig(first_name),
        Commands::CreateTx { .. } => {
            // Planner-backed create-tx runs after sync once we have a fresh snapshot.
            Wallet::show_balance()
        }
        Commands::CreateMultisigTx { .. } => {
            // Planner-backed create-multisig-tx runs after sync once we have a fresh snapshot.
            Wallet::show_balance()
        }
        Commands::MigrateV0Notes { .. } => {
            // Planner-backed v0 migration runs after sync once we have a fresh snapshot.
            Wallet::show_balance()
        }
        Commands::SignMultisigTx {
            transaction,
            sign_keys,
        } => Wallet::sign_multisig_tx(transaction, sign_keys.as_deref()),
        Commands::SendTx { transaction } => Wallet::send_tx(transaction),
        Commands::ShowTx { transaction } => Wallet::show_tx(transaction),
        Commands::ShowBalance => Wallet::show_balance(),
        Commands::ExportMasterPubkey => Wallet::export_master_pubkey(),
        Commands::ImportMasterPubkey { key_path } => Wallet::import_master_pubkey(key_path),
        Commands::ListActiveAddresses => Wallet::list_active_addresses(),
        Commands::SetActiveMasterAddress { address_b58 } => {
            Wallet::set_active_master_address(address_b58)
        }
        Commands::ListMasterAddresses => Wallet::list_master_addresses(),
        Commands::ShowSeedphrase => Wallet::show_seed_phrase(),
        Commands::ShowMasterZPub => Wallet::show_master_pubkey(),
        Commands::ShowMasterZPrv => Wallet::show_master_privkey(),
        Commands::ShowMasterPrv => Wallet::show_master_prv(),
        Commands::ShowKeyTree { include_values } => Wallet::show_key_tree(*include_values),
        Commands::TxAccepted { .. } => {
            unreachable!("transaction-accepted handled earlier")
        }
        Commands::TxStatus { .. } => {
            unreachable!("tx-status handled earlier")
        }
    }?;

    // If this command requires sync, update the balance using a synchronous poke
    if requires_sync {
        info!(
            "Command requires syncing the current balance, connecting to Nockchain gRPC server..."
        );
        let mut pubkey_peek_slab = NounSlab::new();
        let tracked_tag = make_tas(&mut pubkey_peek_slab, "tracked-pubkeys").as_noun();
        let path = T(&mut pubkey_peek_slab, &[tracked_tag, SIG]);
        pubkey_peek_slab.set_root(path);
        let pubkey_slab = wallet.app.peek_handle(pubkey_peek_slab).await?;

        let mut first_name_peek_slab = NounSlab::new();
        let tracked_tag = make_tas(&mut first_name_peek_slab, "tracked-names").as_noun();
        let path = T(&mut first_name_peek_slab, &[tracked_tag, SIG]);
        first_name_peek_slab.set_root(path);
        let first_name_slab = wallet.app.peek_handle(first_name_peek_slab).await?;

        let pubkeys = if let Some(pubkey_slab) = pubkey_slab {
            pubkey_slab
                .to_vec()
                .iter()
                .map(|key| {
                    let space = key.noun_space();
                    String::from_noun(unsafe { key.root() }, &space)
                })
                .collect::<Result<Vec<String>, NounDecodeError>>()?
                .into_iter()
                .filter_map(|value| match normalize_watch_address(value) {
                    Ok(Some(normalized)) => Some(Ok(normalized)),
                    Ok(None) => None,
                    Err(err) => Some(Err(err)),
                })
                .collect::<Result<Vec<String>, NockAppError>>()?
        } else {
            Vec::new()
        };

        let first_names: Vec<String> = if let Some(name_slab) = first_name_slab {
            let names_noun = unsafe { name_slab.root() };
            let name_space = name_slab.noun_space();
            <Vec<String>>::from_noun(names_noun, &name_space)?
        } else {
            Vec::new()
        };

        let connection_target = cli.connection.target();
        let sync_result =
            connection::sync_wallet_balance(&mut wallet, &connection_target, pubkeys, first_names)
                .await?;

        synced_snapshot_for_planner = sync_result.normalized_snapshot;

        for poke in sync_result.pokes {
            let _ = wallet
                .app
                .poke(SystemWire.to_wire(), poke)
                .await
                .expect("poke should succeed");
        }
    }

    if let Commands::MigrateV0Notes { destination } = &cli.command {
        let mut prepared = wallet
            .prepare_migrate_v0_notes_per_signer(
                synced_snapshot_for_planner.take(),
                destination.clone(),
            )
            .await?;
        if prepared.summary.created_count == 0 {
            let markdown = Wallet::format_migrate_v0_notes_summary(&prepared.summary);
            let skin = MadSkin::default_dark();
            println!("{}", skin.term_text(&markdown));
            return Err(NockAppError::OtherError(
                "No v0 migration transactions were created".to_string(),
            ));
        }

        let tx_dir = Path::new("txs");
        let before = Wallet::snapshot_written_txs(tx_dir).await?;
        let (noun, operation) = prepared.take_poke().ok_or_else(|| {
            NockAppError::from(CrownError::Unknown(
                "migrate-v0-notes prepared migration transactions but did not produce a batch create poke"
                    .to_string(),
            ))
        })?;
        wallet
            .app
            .add_io_driver(one_punch_driver(noun, operation))
            .await;
        wallet.app.add_io_driver(file_driver()).await;
        wallet.app.add_io_driver(markdown_driver()).await;
        wallet.app.add_io_driver(exit_driver()).await;

        match wallet.app.run().await {
            Ok(_) => {
                let after = Wallet::snapshot_written_txs(tx_dir).await?;
                let tx_paths = Wallet::detect_written_tx_paths(&before, &after)?;
                let summary = prepared.finalize(tx_paths)?;
                let markdown = Wallet::format_migrate_v0_notes_summary(&summary);
                let skin = MadSkin::default_dark();
                println!("{}", skin.term_text(&markdown));
            }
            Err(e) => {
                error!("Command failed: {}", e);
                return Err(e);
            }
        }
        return Ok(());
    }

    if let Commands::CreateTx {
        names,
        recipients,
        to,
        amounts,
        amounts_nicks,
        bridge_deposit,
        to_evm_address,
        fee,
        fee_nicks,
        allow_low_fee,
        refund_pkh,
        index,
        hardened,
        include_data,
        sign_keys,
        save_raw_tx,
        note_selection_strategy,
        notes_csv,
    } = &cli.command
    {
        let (recipient_specs, effective_fee) = resolve_ergonomic_outputs_and_fee(
            recipients,
            to,
            amounts,
            amounts_nicks,
            *bridge_deposit,
            to_evm_address.as_deref(),
            *fee,
            *fee_nicks,
        )?;
        let signing_keys = Wallet::collect_signing_keys(*index, *hardened, sign_keys)?;
        poke = wallet
            .create_tx_with_planner(
                synced_snapshot_for_planner.take(),
                names.clone(),
                effective_fee,
                recipient_specs,
                *allow_low_fee,
                refund_pkh.clone(),
                signing_keys,
                *include_data,
                *save_raw_tx,
                *note_selection_strategy,
                None,
                notes_csv.clone(),
                &mut csv_reservation,
            )
            .await?;
    }

    if let Commands::CreateMultisigTx {
        threshold,
        participants,
        names,
        recipients,
        to,
        amounts,
        amounts_nicks,
        bridge_deposit,
        to_evm_address,
        fee,
        fee_nicks,
        allow_low_fee,
        refund_pkh,
        index,
        hardened,
        include_data,
        sign_keys,
        save_raw_tx,
        note_selection_strategy,
        notes_csv,
    } = &cli.command
    {
        let multisig_lock = multisig_lock_from_participants(*threshold, participants)?;
        info!(
            "create-multisig-tx reconstructed multisig lock-root={} ({}-of-{})",
            multisig_lock.lock_root.to_base58(),
            multisig_lock.threshold,
            multisig_lock.participants.len()
        );
        let (recipient_specs, effective_fee) = resolve_ergonomic_outputs_and_fee(
            recipients,
            to,
            amounts,
            amounts_nicks,
            *bridge_deposit,
            to_evm_address.as_deref(),
            *fee,
            *fee_nicks,
        )?;
        let signing_keys = Wallet::collect_signing_keys(*index, *hardened, sign_keys)?;
        poke = wallet
            .create_tx_with_planner(
                synced_snapshot_for_planner.take(),
                names.clone(),
                effective_fee,
                recipient_specs,
                *allow_low_fee,
                refund_pkh.clone(),
                signing_keys,
                *include_data,
                *save_raw_tx,
                *note_selection_strategy,
                Some(multisig_lock),
                notes_csv.clone(),
                &mut csv_reservation,
            )
            .await?;
    }

    // When a notes-CSV reservation is pending, snapshot the tx output directory
    // up front so we can confirm a transaction file was actually written before
    // committing the reservation. A create-tx poke that `!!`s in the kernel
    // (e.g. the planner under-selected and the builder hits "insufficient funds
    // to pay fee and gift") nacks and writes no tx file, yet the NockApp run loop
    // can still exit cleanly — so gating note removal on `run()` returning `Ok`
    // alone silently drops notes that were never spent. Mirror the migrate-v0
    // path and gate on an actual written transaction (`./txs/<name>.tx`).
    // Whether this invocation builds a transaction, and whether it is a multisig
    // build (which needs a `sign-multisig-tx` step before broadcast). Used both to
    // snapshot the tx directory and to print next-step guidance after the run.
    let (is_create_tx, is_multisig_create) = match &cli.command {
        Commands::CreateTx { .. } => (true, false),
        Commands::CreateMultisigTx { .. } => (true, true),
        _ => (false, false),
    };

    let tx_dir = Path::new("txs");
    // Snapshot the tx directory before running when a notes-CSV reservation must
    // be confirmed OR when we intend to report the newly-written tx path.
    let txs_before = if csv_reservation.is_some() || is_create_tx {
        Some(Wallet::snapshot_written_txs(tx_dir).await?)
    } else {
        None
    };

    let command_driver = match &cli.command {
        Commands::RecoverChild { .. }
        | Commands::ImportKeys {
            key_file: Some(_), ..
        } => key_material_driver(poke.0),
        _ => one_punch_driver(poke.0, poke.1),
    };
    wallet.app.add_io_driver(command_driver).await;
    wallet.app.add_io_driver(file_driver()).await;
    wallet.app.add_io_driver(markdown_driver()).await;
    wallet.app.add_io_driver(exit_driver()).await;

    match wallet.app.run().await {
        Ok(_) => {
            // Re-snapshot once and reuse for both the CSV-reservation gate and the
            // next-step guidance so we never read the directory twice.
            let after = match &txs_before {
                Some(_) => Some(Wallet::snapshot_written_txs(tx_dir).await?),
                None => None,
            };

            if let (Some(reservation), Some(before), Some(after)) =
                (&csv_reservation, &txs_before, &after)
            {
                if Wallet::tx_files_changed(before, after) {
                    // A transaction file was written: the spend really happened,
                    // so drop the spent notes from the CSV to avoid reselection.
                    let removed =
                        create_tx::remove_notes_from_csv(&reservation.path, &reservation.selected)?;
                    println!(
                        "Removed {} spent note(s) from {}",
                        removed,
                        reservation.path.display()
                    );
                } else {
                    // No tx file appeared: the kernel rejected the create-tx poke
                    // (no transaction was produced). Leave the notes CSV untouched
                    // and surface the failure rather than reporting success.
                    error!(
                        "create-tx produced no transaction (kernel rejected the poke); \
                         notes CSV {} left unchanged",
                        reservation.path.display()
                    );
                    return Err(NockAppError::from(CrownError::Unknown(
                        "create-tx failed: the wallet kernel did not produce a transaction (see trace above); notes CSV left unchanged".to_string(),
                    )));
                }
            }

            // Report the saved tx file(s) and the exact next command(s) to run,
            // so the user never has to hunt for the derived `./txs/<name>.tx`.
            if is_create_tx {
                if let (Some(before), Some(after)) = (&txs_before, &after) {
                    let created = Wallet::changed_tx_paths(before, after);
                    print_created_tx_guidance(&created, is_multisig_create);
                }
            }
            Ok(())
        }
        Err(e) => {
            error!("Command failed: {}", e);
            Err(e)
        }
    }
}

/// Prints the saved transaction path(s) and the exact next command(s) to run
/// after a successful `create-tx` / `create-multisig-tx`. Multisig builds need a
/// `sign-multisig-tx` step (to collect the remaining signatures) before the
/// `send-tx` broadcast; single-signer builds are ready to broadcast directly.
fn print_created_tx_guidance(created: &[String], is_multisig: bool) {
    if created.is_empty() {
        return;
    }
    let noun = if created.len() == 1 {
        "transaction"
    } else {
        "transactions"
    };
    println!("\nSaved {} {} to ./txs:", created.len(), noun);
    for path in created {
        println!("  {path}");
    }
    println!("\nNext steps:");
    for path in created {
        if is_multisig {
            println!(
                "  # collect the remaining signatures (repeat per co-signer), then broadcast:"
            );
            println!("  nockchain-wallet sign-multisig-tx {path} --sign-keys <index[:hardened]>");
            println!("  nockchain-wallet send-tx {path}");
        } else {
            println!("  nockchain-wallet send-tx {path}");
        }
    }
}

/// Wallet runtime wrapper around the underlying nockapp kernel.
pub struct Wallet {
    app: NockApp,
}

impl Wallet {
    /// Creates a new `Wallet` instance with the given kernel.
    ///
    /// This wraps the kernel in a NockApp, which exposes a substrate
    /// for kernel interaction with IO driver semantics.
    ///
    /// # Arguments
    ///
    /// * `kernel` - The kernel to initialize the wallet with.
    ///
    /// # Returns
    ///
    /// A new `Wallet` instance with the kernel initialized
    /// as a NockApp.
    fn new(nockapp: NockApp) -> Self {
        Wallet { app: nockapp }
    }

    /// Applies the shared Rust fakenet constants so wallet state matches node fakenet defaults.
    #[cfg(test)]
    async fn set_fakenet(&mut self) -> Result<(), NockAppError> {
        self.set_fakenet_with_overrides(None, None).await
    }

    /// Applies shared fakenet constants with optional phase overrides for custom local chains.
    async fn set_fakenet_with_overrides(
        &mut self,
        v1_phase: Option<u64>,
        bythos_phase: Option<u64>,
    ) -> Result<(), NockAppError> {
        let mut slab = NounSlab::new();
        let mut constants = default_fakenet_blockchain_constants();
        if let Some(v1_phase) = v1_phase {
            constants = constants.with_v1_phase(v1_phase);
        }
        if let Some(bythos_phase) = bythos_phase {
            constants = constants.with_bythos_phase(bythos_phase);
        }
        let constants_noun = constants.to_noun(&mut slab);
        let (poke, _) = Self::wallet("fakenet", &[constants_noun], Operation::Poke, &mut slab)?;
        let wire = OnePunchWire::Poke.to_wire();
        let _ = self.app.poke(wire, poke).await?;
        Ok(())
    }

    /// Reads whether current wallet state was initialized in fakenet mode.
    #[cfg(test)]
    async fn is_fakenet(&mut self) -> Result<bool, NockAppError> {
        let mut slab = NounSlab::new();
        let tag = String::from("fakenet").to_noun(&mut slab);
        slab.modify(|_| vec![tag, SIG]);
        let result = self.app.peek(slab).await?;
        let is_fakenet: Option<Option<bool>> =
            unsafe { <Option<Option<bool>>>::from_noun(result.root(), &result.noun_space())? };
        match is_fakenet {
            Some(Some(res)) => Ok(res),
            _ => Err(NockAppError::OtherError(
                "Unexpected result from is_fakenet".to_string(),
            )),
        }
    }

    /// Prepares a wallet command for execution.
    ///
    /// # Arguments
    ///
    /// * `command` - The command to execute.
    /// * `args` - The arguments for the command.
    /// * `operation` - The operation type (Poke or Peek).
    /// * `slab` - The NounSlab to use for the command.
    ///
    /// # Returns
    ///
    /// A `CommandNoun` containing the prepared NounSlab and operation.
    fn wallet(
        command: &str,
        args: &[Noun],
        operation: Operation,
        slab: &mut NounSlab,
    ) -> CommandNoun<NounSlab> {
        let head = make_tas(slab, command).as_noun();

        let tail = match args.len() {
            0 => D(0),
            1 => args[0],
            _ => T(slab, args),
        };

        let full = T(slab, &[head, tail]);

        slab.set_root(full);
        Ok((slab.clone(), operation))
    }

    /// Generates a new key pair. Will be a version 0 key until the wallet supports v1 transactions
    ///
    /// # Arguments
    ///
    /// * `entropy` - The entropy to use for key generation.
    /// * `sal` - The salt to use for key generation.
    fn keygen(entropy: &[u8; 32], sal: &[u8; 16]) -> CommandNoun<NounSlab> {
        let mut slab: NounSlab<NockJammer> = NounSlab::new();
        let ent: Byts = Byts::new(entropy.to_vec());
        let ent_noun = ent.into_noun(&mut slab);
        let sal: Byts = Byts::new(sal.to_vec());
        let sal_noun = sal.into_noun(&mut slab);
        Self::wallet("keygen", &[ent_noun, sal_noun], Operation::Poke, &mut slab)
    }

    ///// Updates the keys in the wallet.
    /////
    ///// # Arguments
    /////
    ///// * `entropy` - The entropy to use for key generation.
    ///// * `salt` - The salt to use for key generation.
    //fn upgrade_keys(entropy: &[u8; 32], salt: &[u8; 16]) -> CommandNoun<NounSlab> {
    //    let mut slab = NounSlab::new();
    //    let ent: Byts = Byts::new(entropy.to_vec());
    //    let ent_noun = ent.into_noun(&mut slab);
    //    let sal: Byts = Byts::new(salt.to_vec());
    //    let sal_noun = sal.into_noun(&mut slab);
    //    Self::wallet(
    //        "upgrade-keys-v2",
    //        &[ent_noun, sal_noun],
    //        Operation::Poke,
    //        &mut slab,
    //    )
    //}

    /// Derives a child key from the current master key path.
    ///
    /// # Arguments
    ///
    /// * `index` - The index of the child key to derive.
    /// * `hardened` - Whether the child key should be hardened.
    /// * `label` - Optional label persisted alongside the derived key.
    fn derive_child(index: u64, hardened: bool, label: &Option<String>) -> CommandNoun<NounSlab> {
        let mut slab: NounSlab<NockJammer> = NounSlab::new();
        let index_noun = D(index);
        let hardened_noun = if hardened { YES } else { NO };
        let label_noun = label.as_ref().map_or(SIG, |l| {
            let label_noun = l.into_noun(&mut slab);
            T(&mut slab, &[SIG, label_noun])
        });

        Self::wallet(
            "derive-child",
            &[index_noun, hardened_noun, label_noun],
            Operation::Poke,
            &mut slab,
        )
    }

    /// Checks retained child identity before any key is stored or exported.
    fn recover_child(index: u64, hardened: bool, retained: &str) -> CommandNoun<NounSlab> {
        if index >= (1u64 << 31) {
            return Err(CrownError::Unknown("Child index must be below 2^31".into()).into());
        }
        let mut slab = NounSlab::new();
        let retained_noun = make_tas(&mut slab, retained).as_noun();
        let hardened_noun = if hardened { YES } else { NO };
        Self::wallet(
            "recover-child",
            &[D(index), hardened_noun, retained_noun],
            Operation::Poke,
            &mut slab,
        )
    }

    fn markdown_text_from_effect(effect: &NounSlab) -> Result<Option<String>, NockAppError> {
        let space = effect.noun_space();
        let Ok(effect_cell) = unsafe { effect.root() }.in_space(&space).as_cell() else {
            return Ok(None);
        };
        if effect_cell.head().eq_bytes(b"markdown") {
            let markdown_text = effect_cell.tail();
            let atom = markdown_text
                .as_atom()
                .map_err(|_| CrownError::Unknown("Malformed markdown effect".to_string()))?;
            return Ok(Some(
                String::from_utf8_lossy(&atom.to_bytes_until_nul()?).to_string(),
            ));
        }
        Ok(None)
    }

    fn is_exit_effect(effect: &NounSlab) -> bool {
        let space = effect.noun_space();
        let Ok(effect_cell) = unsafe { effect.root() }.in_space(&space).as_cell() else {
            return false;
        };
        effect_cell.head().eq_bytes(b"exit")
    }

    fn derived_address_from_effects(effects: &[NounSlab]) -> Result<String, NockAppError> {
        let mut derived_address: Option<String> = None;
        let mut markdown_blocks = Vec::new();

        for effect in effects {
            if let Some(markdown) = Self::markdown_text_from_effect(effect)? {
                for line in markdown.lines() {
                    let trimmed = line.trim();
                    if let Some(address) = trimmed.strip_prefix("- Address: ") {
                        let candidate = address.trim();
                        if !candidate.is_empty() && candidate != "N/A (private key)" {
                            derived_address = Some(candidate.to_string());
                        }
                    }
                }
                markdown_blocks.push(markdown);
            }
        }

        derived_address.ok_or_else(|| {
            CrownError::Unknown(format!(
                "derive-child batch could not extract a derived address from wallet output: {:?}",
                markdown_blocks
            ))
            .into()
        })
    }

    async fn derive_child_batch(
        &mut self,
        start_index: u64,
        count: u64,
        hardened: bool,
        label_prefix: &Option<String>,
    ) -> Result<Vec<(u64, String)>, NockAppError> {
        let end_exclusive = start_index.checked_add(count).ok_or_else(|| {
            CrownError::Unknown("derive-child-batch index range overflowed".to_string())
        })?;
        if end_exclusive > (1u64 << 31) {
            return Err(CrownError::Unknown(
                "derive-child-batch index must stay below 2^31".to_string(),
            )
            .into());
        }

        let mut derive_requests = Vec::with_capacity(count as usize);
        for offset in 0..count {
            let index = start_index + offset;
            let label = label_prefix
                .as_ref()
                .map(|prefix| format!("{prefix}-{index}"));
            let (noun, _) = Self::derive_child(index, hardened, &label)?;
            derive_requests.push((index, noun));
        }

        let (derived_sender, mut derived_receiver) =
            tokio::sync::mpsc::unbounded_channel::<Result<(u64, String), NockAppError>>();

        self.app
            .add_io_driver(make_driver(move |handle| async move {
                for (index, poke) in derive_requests {
                    match handle.poke(OnePunchWire::Poke.to_wire(), poke).await? {
                        PokeResult::Ack => {}
                        PokeResult::Nack => {
                            let _ = handle.exit.exit(1).await;
                            return Err(NockAppError::PokeFailed);
                        }
                    }

                    let mut effects = Vec::new();
                    loop {
                        let effect = handle.next_effect().await?;
                        let is_exit = Self::is_exit_effect(&effect);
                        effects.push(effect);
                        if is_exit {
                            break;
                        }
                    }

                    let address = Self::derived_address_from_effects(&effects)?;
                    if derived_sender.send(Ok((index, address))).is_err() {
                        return Err(CrownError::Unknown(
                            "derive-child-batch receiver dropped unexpectedly".to_string(),
                        )
                        .into());
                    }
                }

                handle.exit.exit(0).await?;
                Ok(())
            }))
            .await;

        self.app.run().await?;

        let mut derived = Vec::with_capacity(count as usize);
        while let Some(derive_result) = derived_receiver.recv().await {
            derived.push(derive_result?);
        }

        if derived.len() != count as usize {
            return Err(CrownError::Unknown(format!(
                "derive-child-batch expected {} derived addresses, got {}",
                count,
                derived.len()
            ))
            .into());
        }

        Ok(derived)
    }

    /// Signs a transaction.
    ///
    /// # Arguments
    ///
    /// * `transaction_path` - Path to the transaction file
    /// * `index` - Optional index of the key to use for signing
    #[allow(dead_code)]
    fn sign_tx(
        transaction_path: &str,
        index: Option<u64>,
        hardened: bool,
    ) -> CommandNoun<NounSlab> {
        let mut slab = NounSlab::new();

        // Validate index is within range (though clap should prevent this)
        if let Some(idx) = index {
            if idx >= 2 << 31 {
                return Err(
                    CrownError::Unknown("Key index must not exceed 2^31 - 1".into()).into(),
                );
            }
        }

        // Read and decode the input bundle
        let transaction_data = fs::read(transaction_path)
            .map_err(|e| CrownError::Unknown(format!("Failed to read transaction: {}", e)))?;

        // Convert the bundle data into a noun using cue
        let transaction_noun = slab
            .cue_into(transaction_data.as_bytes()?)
            .map_err(|e| CrownError::Unknown(format!("Failed to decode transaction: {}", e)))?;

        // Format information about signing key
        let sign_key_noun = match index {
            Some(i) => {
                let inner = D(i);
                let hardened_noun = if hardened { YES } else { NO };
                T(&mut slab, &[D(0), inner, hardened_noun])
            }
            None => SIG,
        };

        // Generate random entropy
        let mut entropy_bytes = [0u8; 32];
        getrandom::fill(&mut entropy_bytes).map_err(|e| CrownError::Unknown(e.to_string()))?;
        let entropy = from_bytes(&mut slab, &entropy_bytes).as_noun();

        Self::wallet(
            "sign-tx",
            &[transaction_noun, sign_key_noun, entropy],
            Operation::Poke,
            &mut slab,
        )
    }

    /// Signs an arbitrary message payload with the requested signing key.
    fn sign_message(
        message_bytes: &[u8],
        index: Option<u64>,
        hardened: bool,
    ) -> CommandNoun<NounSlab> {
        let mut slab = NounSlab::new();

        if let Some(idx) = index {
            if idx >= 2 << 31 {
                return Err(
                    CrownError::Unknown("Key index must not exceed 2^31 - 1".into()).into(),
                );
            }
        }

        let msg_atom = from_bytes(&mut slab, message_bytes).as_noun();

        let sign_key_noun = match index {
            Some(i) => {
                let inner = D(i);
                let hardened_noun = if hardened { YES } else { NO };
                T(&mut slab, &[D(0), inner, hardened_noun])
            }
            None => SIG,
        };

        Self::wallet(
            "sign-message",
            &[msg_atom, sign_key_noun],
            Operation::Poke,
            &mut slab,
        )
    }

    /// Verifies a signature over an arbitrary message payload.
    fn verify_message(
        message_bytes: &[u8],
        signature_jam: &[u8],
        pubkey_b58: &str,
    ) -> CommandNoun<NounSlab> {
        let mut slab = NounSlab::new();
        let msg_atom = from_bytes(&mut slab, message_bytes).as_noun();
        let sig_atom = from_bytes(&mut slab, signature_jam).as_noun();
        let pk_noun = make_tas(&mut slab, pubkey_b58).as_noun();

        Self::wallet(
            "verify-message",
            &[msg_atom, sig_atom, pk_noun],
            Operation::Poke,
            &mut slab,
        )
    }

    /// Signs a base58 tip5 hash directly without message prehashing.
    fn sign_hash(hash_b58: &str, index: Option<u64>, hardened: bool) -> CommandNoun<NounSlab> {
        let mut slab = NounSlab::new();

        if let Some(idx) = index {
            if idx >= 2 << 31 {
                return Err(
                    CrownError::Unknown("Key index must not exceed 2^31 - 1".into()).into(),
                );
            }
        }

        let hash_noun = make_tas(&mut slab, hash_b58).as_noun();
        let sign_key_noun = match index {
            Some(i) => {
                let inner = D(i);
                let hardened_noun = if hardened { YES } else { NO };
                T(&mut slab, &[D(0), inner, hardened_noun])
            }
            None => SIG,
        };

        Self::wallet(
            "sign-hash",
            &[hash_noun, sign_key_noun],
            Operation::Poke,
            &mut slab,
        )
    }

    /// Verifies a signature over a base58 tip5 hash.
    fn verify_hash(
        hash_b58: &str,
        signature_jam: &[u8],
        pubkey_b58: &str,
    ) -> CommandNoun<NounSlab> {
        let mut slab = NounSlab::new();
        let hash_noun = make_tas(&mut slab, hash_b58).as_noun();
        let sig_atom = from_bytes(&mut slab, signature_jam).as_noun();
        let pk_noun = make_tas(&mut slab, pubkey_b58).as_noun();

        Self::wallet(
            "verify-hash",
            &[hash_noun, sig_atom, pk_noun],
            Operation::Poke,
            &mut slab,
        )
    }

    /// Imports keys from a seed phrase.
    ///
    /// # Arguments
    ///
    /// * `seed_phrase` - The seed phrase to generate the master private key from.
    /// * `version` - The version tag to attach to the generated master key.
    fn import_seed_phrase(seed_phrase: &str, version: u64) -> CommandNoun<NounSlab> {
        let mut slab = NounSlab::new();
        let seed_phrase_noun = make_tas(&mut slab, seed_phrase).as_noun();
        let version_noun = D(version);
        Self::wallet(
            "import-seed-phrase",
            &[seed_phrase_noun, version_noun],
            Operation::Poke,
            &mut slab,
        )
    }

    /// Imports keys.
    ///
    /// # Arguments
    ///
    /// * `input_path` - Path to jammed keys file
    fn import_keys(input_path: &str) -> CommandNoun<NounSlab> {
        let mut slab = NounSlab::new();

        let key_data = fs::read(input_path)
            .map_err(|e| CrownError::Unknown(format!("Failed to read master pubkeys: {}", e)))?;

        let pubkey_noun = slab
            .cue_into(key_data.as_bytes()?)
            .map_err(|e| CrownError::Unknown(format!("Failed to decode master pubkeys: {}", e)))?;

        Self::wallet("import-keys", &[pubkey_noun], Operation::Poke, &mut slab)
    }

    fn read_extended_key_file(path: &Path) -> Result<Zeroizing<String>, NockAppError> {
        fs::read_to_string(path).map(Zeroizing::new).map_err(|err| {
            CrownError::Unknown(format!("Failed to read extended key file: {err}")).into()
        })
    }

    /// Imports an extended key.
    ///
    /// # Arguments
    ///
    /// * `extended_key` - Extended key string (e.g., "zprv..." or "zpub...")
    fn import_extended(extended_key: &str) -> CommandNoun<NounSlab> {
        let mut slab = NounSlab::new();
        let key_noun = make_tas(&mut slab, extended_key).as_noun();
        Self::wallet("import-extended", &[key_noun], Operation::Poke, &mut slab)
    }

    fn import_extended_checked(extended_key: &str) -> CommandNoun<NounSlab> {
        let mut slab = NounSlab::new();
        let key_noun = make_tas(&mut slab, extended_key).as_noun();
        Self::wallet(
            "import-extended-checked",
            &[key_noun],
            Operation::Poke,
            &mut slab,
        )
    }

    /// Imports a watch-only public key.
    ///
    /// # Arguments
    ///
    /// * `watch_address` - Watch-only b58 encoded address. Can be v1 or v0.
    fn watch_address(watch_address: &str) -> CommandNoun<NounSlab> {
        let mut slab = NounSlab::new();
        let address_noun = make_tas(&mut slab, watch_address).as_noun();
        Self::wallet("watch-address", &[address_noun], Operation::Poke, &mut slab)
    }

    /// Imports a watch-only first name.
    ///
    /// # Arguments
    ///
    /// * `first_name` - Base58-encoded first name hash.
    #[allow(dead_code)]
    fn watch_first_name(first_name: &str) -> CommandNoun<NounSlab> {
        let mut slab = NounSlab::new();
        let first_name_noun = make_tas(&mut slab, first_name).as_noun();
        let lock_noun = SIG; // unit: no known lock provided
        Self::wallet(
            "watch-first-name",
            &[first_name_noun, lock_noun],
            Operation::Poke,
            &mut slab,
        )
    }

    /// Imports a watch-only multisig lock by its parameters.
    ///
    /// # Arguments
    ///
    /// * `m` - The M value of the multisig.
    /// * `pubkeys_str` - Comma-separated list of base58 pubkey hashes.
    fn watch_multisig(m: u64, pubkeys_str: &str) -> CommandNoun<NounSlab> {
        let mut slab = NounSlab::new();
        let args = Self::build_multisig_args(m, pubkeys_str, &mut slab)?;
        Self::wallet("watch-address-multisig", &args, Operation::Poke, &mut slab)
    }

    /// Builds the `[m pubkeys]` argument pair shared by every multisig command
    /// (watch, csv listing, balance) from a threshold and comma-separated
    /// base58 pubkey hashes, validating `0 < m <= pubkeys.len()`.
    fn build_multisig_args(
        m: u64,
        pubkeys_str: &str,
        slab: &mut NounSlab,
    ) -> Result<[Noun; 2], NockAppError> {
        if m == 0 {
            return Err(CrownError::Unknown("m must be greater than 0 for multisig".into()).into());
        }

        let pubkey_hashes = Self::parse_pubkey_hashes(pubkeys_str)?;

        if m as usize > pubkey_hashes.len() {
            return Err(CrownError::Unknown(format!(
                "m ({}) cannot exceed number of pubkeys ({})",
                m,
                pubkey_hashes.len()
            ))
            .into());
        }

        let m_noun = D(m);
        let pubkeys_noun = pubkey_hashes.into_iter().rev().fold(D(0), |acc, hash| {
            let hash_b58 = hash.to_base58();
            let hash_noun = make_tas(slab, &hash_b58).as_noun();
            Cell::new(slab, hash_noun, acc).as_noun()
        });

        Ok([m_noun, pubkeys_noun])
    }

    /// Lists notes in an already-watched multisig in CSV format.
    ///
    /// # Arguments
    ///
    /// * `first_name` - Base58 first-name of the watched multisig.
    fn list_notes_by_multisig_csv(first_name: &str) -> CommandNoun<NounSlab> {
        let mut slab = NounSlab::new();
        let first_name_noun = make_tas(&mut slab, first_name).as_noun();
        Self::wallet(
            "list-notes-by-multisig-csv",
            &[first_name_noun],
            Operation::Poke,
            &mut slab,
        )
    }

    /// Shows the aggregate balance of an already-watched multisig.
    ///
    /// # Arguments
    ///
    /// * `first_name` - Base58 first-name of the watched multisig.
    fn show_balance_multisig(first_name: &str) -> CommandNoun<NounSlab> {
        let mut slab = NounSlab::new();
        let first_name_noun = make_tas(&mut slab, first_name).as_noun();
        Self::wallet(
            "show-balance-multisig",
            &[first_name_noun],
            Operation::Poke,
            &mut slab,
        )
    }

    fn load_multisig_watch_manifest_pokes(
        threshold: u64,
        manifest_path: &str,
    ) -> Result<Vec<NounSlab>, NockAppError> {
        let manifest = fs::read_to_string(manifest_path).map_err(|err| {
            CrownError::Unknown(format!(
                "Failed to read multisig watch manifest '{}': {}",
                manifest_path, err
            ))
        })?;

        let mut pokes = Vec::new();
        for entry in manifest.lines().map(str::trim) {
            if entry.is_empty() || entry.starts_with('#') {
                continue;
            }

            let (noun, _) = Self::watch_multisig(threshold, entry)?;
            pokes.push(noun);
        }

        if pokes.is_empty() {
            return Err(CrownError::Unknown(format!(
                "Multisig watch manifest '{}' contained no entries",
                manifest_path
            ))
            .into());
        }

        Ok(pokes)
    }

    /// Exports keys to a file.
    fn export_keys() -> CommandNoun<NounSlab> {
        let mut slab = NounSlab::new();
        Self::wallet("export-keys", &[], Operation::Poke, &mut slab)
    }

    #[allow(dead_code)]
    /// Builds a kernel timelock intent from optional absolute/relative ranges.
    fn timelock_intent_from_ranges(
        absolute: Option<TimelockRangeAbsolute>,
        relative: Option<TimelockRangeRelative>,
    ) -> Option<v0::TimelockIntent> {
        if absolute.is_none() && relative.is_none() {
            None
        } else {
            Some(v0::TimelockIntent {
                absolute: absolute.unwrap_or_else(TimelockRangeAbsolute::none),
                relative: relative.unwrap_or_else(TimelockRangeRelative::none),
            })
        }
    }

    /// Parses `"[first last],[first last]"` note-name syntax used by create-tx.
    fn parse_note_names(raw: &str) -> Result<Vec<(String, String)>, NockAppError> {
        let mut names = Vec::new();

        for piece in raw.split(',') {
            let trimmed = piece.trim();
            if trimmed.is_empty() {
                continue;
            }

            if !trimmed.starts_with('[') || !trimmed.ends_with(']') {
                return Err(CrownError::Unknown(format!(
                    "Invalid note name '{}', expected [first last]",
                    trimmed
                ))
                .into());
            }

            let inner = &trimmed[1..trimmed.len() - 1];
            let parts: Vec<&str> = inner.split_whitespace().collect();
            if parts.len() != 2 {
                return Err(CrownError::Unknown(format!(
                    "Invalid note name '{}', expected exactly two components",
                    trimmed
                ))
                .into());
            }

            let first = parts[0].to_string();
            let last = parts[1].to_string();
            names.push((first, last));
        }

        if names.is_empty() {
            return Err(
                CrownError::Unknown("At least one note name must be provided".to_string()).into(),
            );
        }

        Ok(names)
    }

    /// Resolves effective sign-key list from explicit `--sign-key` or index/hardened fallback.
    fn collect_signing_keys(
        index: Option<u64>,
        hardened: bool,
        sign_keys: &[String],
    ) -> Result<Vec<(u64, bool)>, NockAppError> {
        if !sign_keys.is_empty() {
            sign_keys
                .iter()
                .map(|entry| Self::parse_sign_key_entry(entry))
                .collect()
        } else if let Some(idx) = index {
            Ok(vec![(idx, hardened)])
        } else {
            Ok(Vec::new())
        }
    }

    /// Parses one `index[:hardened]` sign-key token from CLI input.
    fn parse_sign_key_entry(entry: &str) -> Result<(u64, bool), NockAppError> {
        let trimmed = entry.trim();
        if trimmed.is_empty() {
            return Err(CrownError::Unknown("Sign key entries cannot be empty".to_string()).into());
        }

        let (index_part, hardened_part) = trimmed
            .split_once(':')
            .map(|(index, hardened)| (index, Some(hardened)))
            .unwrap_or((trimmed, None));
        Self::parse_sign_key_components(index_part, hardened_part)
    }

    /// Lists all notes in the wallet.
    fn list_notes() -> CommandNoun<NounSlab> {
        let mut slab = NounSlab::new();
        Self::wallet("list-notes", &[], Operation::Poke, &mut slab)
    }

    /// Exports the master public key.
    ///
    /// # Returns
    ///
    /// Retrieves and displays master public key and chaincode.
    fn export_master_pubkey() -> CommandNoun<NounSlab> {
        let mut slab = NounSlab::new();
        Self::wallet("export-master-pubkey", &[], Operation::Poke, &mut slab)
    }

    /// Imports a master public key.
    ///
    /// # Arguments
    ///
    /// * `key` - Base58-encoded public key
    /// * `chain_code` - Base58-encoded chain code
    fn import_master_pubkey(input_path: &str) -> CommandNoun<NounSlab> {
        let mut slab = NounSlab::new();

        let key_data = fs::read(input_path)
            .map_err(|e| CrownError::Unknown(format!("Failed to read master pubkeys: {}", e)))?;

        let pubkey_noun = slab
            .cue_into(key_data.as_bytes()?)
            .map_err(|e| CrownError::Unknown(format!("Failed to decode master pubkeys: {}", e)))?;

        Self::wallet(
            "import-master-pubkey",
            &[pubkey_noun],
            Operation::Poke,
            &mut slab,
        )
    }

    /// Creates a transaction from a transaction file.
    ///
    /// # Arguments
    ///
    /// * `transaction_path` - Path to the transaction file to create transaction from
    fn send_tx(transaction_path: &str) -> CommandNoun<NounSlab> {
        // Read and decode the transaction file
        let transaction_data = fs::read(transaction_path)
            .map_err(|e| CrownError::Unknown(format!("Failed to read transaction file: {}", e)))?;

        let mut slab = NounSlab::new();
        let transaction_noun = slab.cue_into(transaction_data.as_bytes()?).map_err(|e| {
            CrownError::Unknown(format!("Failed to decode transaction data: {}", e))
        })?;

        Self::wallet("send-tx", &[transaction_noun], Operation::Poke, &mut slab)
    }

    fn is_forbidden_display_char(c: char) -> bool {
        c.is_control()
            || matches!(
                c,
                '\u{061C}'
                    | '\u{200E}'
                    | '\u{200F}'
                    | '\u{202A}'..='\u{202E}'
                    | '\u{2066}'..='\u{2069}'
            )
    }

    fn verify_lock_merkle_proof(
        lmp: &nockchain_types::tx_engine::v1::tx::LockMerkleProof,
        expected_first_name: &nockchain_types::tx_engine::common::Hash,
    ) -> Result<(), NockAppError> {
        use nockchain_types::tx_engine::common::FirstName;
        use nockchain_types::tx_engine::v1::hashable::{hash_leaf_atom, hash_pair, HashHashable};
        use nockchain_types::tx_engine::v1::tx::LockMerkleProof;

        let sc = lmp.spend_condition();
        if sc.0.is_empty() {
            return Err(CrownError::Unknown(
                "Input LockMerkleProof has an empty spend condition".to_string(),
            )
            .into());
        }

        let proof = lmp.proof();
        let derived_first = FirstName::from_lock_root(&proof.root)
            .map_err(|e| CrownError::Unknown(format!("Invalid input LockMerkleProof root: {e}")))?;
        if derived_first.as_hash() != expected_first_name {
            return Err(CrownError::Unknown(
                "Input LockMerkleProof root does not match note first-name".to_string(),
            )
            .into());
        }

        let axis = lmp.axis();
        match lmp {
            LockMerkleProof::Stub(_) => {
                if axis != 1 {
                    return Err(CrownError::Unknown(
                        "Stub LockMerkleProof axis must be 1".to_string(),
                    )
                    .into());
                }
            }
            LockMerkleProof::Full(_) => {
                if axis != 1 {
                    let arity: u64 = match axis {
                        6..=7 => 2,
                        12..=15 => 4,
                        24..=31 => 8,
                        48..=63 => 16,
                        _ => {
                            return Err(CrownError::Unknown(
                                "Invalid Full LockMerkleProof authorization axis".to_string(),
                            )
                            .into());
                        }
                    };
                    let expected_tag = hash_leaf_atom(arity).map_err(|e| {
                        CrownError::Unknown(format!("Failed to hash lock arity tag: {e}"))
                    })?;
                    if proof.path.last() != Some(&expected_tag) {
                        return Err(CrownError::Unknown(
                            "Full LockMerkleProof path does not authenticate lock arity tag"
                                .to_string(),
                        )
                        .into());
                    }
                }
            }
        }

        if axis == 0 {
            return Err(CrownError::Unknown(
                "Input LockMerkleProof has invalid zero axis".to_string(),
            )
            .into());
        }

        let mut current = sc
            .hash_digest()
            .map_err(|e| CrownError::Unknown(format!("Invalid input spend-condition hash: {e}")))?;
        let mut cur_axis = axis;
        let mut path_iter = proof.path.iter();
        let merkle_ok = loop {
            if cur_axis == 1 {
                break current == proof.root && path_iter.next().is_none();
            }
            let Some(sib) = path_iter.next() else {
                break false;
            };
            if cur_axis == 2 {
                break hash_pair(&current, sib) == proof.root && path_iter.next().is_none();
            }
            if cur_axis == 3 {
                break hash_pair(sib, &current) == proof.root && path_iter.next().is_none();
            }
            if cur_axis & 1 == 0 {
                current = hash_pair(&current, sib);
                cur_axis /= 2;
            } else {
                current = hash_pair(sib, &current);
                cur_axis = (cur_axis - 1) / 2;
            }
        };

        if !merkle_ok {
            return Err(CrownError::Unknown(
                "Input LockMerkleProof failed Merkle verification against note first-name"
                    .to_string(),
            )
            .into());
        }

        Ok(())
    }

    /// Validates untrusted transaction metadata and display fields before rendering or signing.
    fn validate_transaction_for_display(
        tx: &nockchain_types::tx_engine::v1::tx::TransactionV1,
    ) -> Result<(), NockAppError> {
        use nockchain_types::tx_engine::common::FirstName;
        use nockchain_types::tx_engine::v1::tx::{LockMetadata, VersionedLockMetadata};

        if tx.name.is_empty()
            || tx.name.chars().any(Self::is_forbidden_display_char)
            || tx.name.contains('/')
            || tx.name.contains('\\')
            || tx.name.contains("..")
        {
            return Err(CrownError::Unknown(
                "Invalid transaction name: control characters, bidi overrides, and path separators are forbidden"
                    .to_string(),
            )
            .into());
        }

        for (claimed_first_name, lock_meta) in &tx.metadata.outputs.0 {
            let derived_first_name = match lock_meta {
                LockMetadata::Legacy(legacy) => {
                    let root = legacy.lock.hash().map_err(|e| {
                        CrownError::Unknown(format!("Invalid output lock metadata: {e}"))
                    })?;
                    FirstName::from_lock_root(&root).map_err(|e| {
                        CrownError::Unknown(format!("Invalid output lock root: {e}"))
                    })?
                }
                LockMetadata::Versioned(VersionedLockMetadata::Lock { lock, .. }) => {
                    let root = lock.hash().map_err(|e| {
                        CrownError::Unknown(format!("Invalid output lock metadata: {e}"))
                    })?;
                    FirstName::from_lock_root(&root).map_err(|e| {
                        CrownError::Unknown(format!("Invalid output lock root: {e}"))
                    })?
                }
                LockMetadata::Versioned(VersionedLockMetadata::LockRoot(root))
                | LockMetadata::Versioned(VersionedLockMetadata::BridgeDeposit { root, .. })
                | LockMetadata::Versioned(VersionedLockMetadata::BridgeWithdrawal {
                    root, ..
                }) => FirstName::from_lock_root(root)
                    .map_err(|e| CrownError::Unknown(format!("Invalid output lock root: {e}")))?,
            };

            if derived_first_name.as_hash() != claimed_first_name {
                return Err(CrownError::Unknown(format!(
                    "Output lock metadata does not match committed first-name {} (derived {})",
                    claimed_first_name.to_base58(),
                    derived_first_name.as_hash().to_base58()
                ))
                .into());
            }
        }

        Ok(())
    }

    /// Validates an untrusted multisig transaction before adding local signatures.
    ///
    /// Enforces that every spend is a v1 multisig (`m >= 2`), all spends share one
    /// consistent lock first-name (preventing unrelated wallet notes from being
    /// smuggled into a co-sign request), and `inputs.metadata`, `spends`, and
    /// `witness_data` agree on both note names and spend conditions.
    fn validate_multisig_transaction_for_signing(
        tx: &nockchain_types::tx_engine::v1::tx::TransactionV1,
    ) -> Result<(), NockAppError> {
        use std::collections::BTreeMap;

        use nockchain_types::tx_engine::v1::tx::{
            InputMetadata, LockPrimitive, Spend, WitnessData,
        };

        Self::validate_transaction_for_display(tx)?;

        if tx.spends.0.is_empty() {
            return Err(CrownError::Unknown(
                "Refusing to sign multisig transaction with no spends".to_string(),
            )
            .into());
        }

        let InputMetadata::SpendConditions(input_meta) = &tx.metadata.inputs else {
            return Err(CrownError::Unknown(
                "Multisig signing requires v1 spend-condition input metadata".to_string(),
            )
            .into());
        };
        let WitnessData::Witnesses(witness_map) = &tx.witness_data else {
            return Err(CrownError::Unknown(
                "Multisig signing requires v1 witness data".to_string(),
            )
            .into());
        };

        let meta_by_name: BTreeMap<([u64; 5], [u64; 5]), _> = input_meta
            .0
            .iter()
            .map(|(n, sc)| ((n.first.to_array(), n.last.to_array()), sc))
            .collect();
        let witness_by_name: BTreeMap<([u64; 5], [u64; 5]), _> = witness_map
            .0
            .iter()
            .map(|(n, w)| ((n.first.to_array(), n.last.to_array()), w))
            .collect();

        if meta_by_name.len() != tx.spends.0.len() || witness_by_name.len() != tx.spends.0.len() {
            return Err(CrownError::Unknown(
                "Multisig transaction spends, input metadata, and witness data key sets do not match"
                    .to_string(),
            )
            .into());
        }

        let mut expected_first_name: Option<[u64; 5]> = None;
        for (note_name, spend) in &tx.spends.0 {
            let Spend::Witness(spend1) = spend else {
                return Err(CrownError::Unknown(
                    "Multisig signing rejects legacy v0 spends".to_string(),
                )
                .into());
            };
            let key = (note_name.first.to_array(), note_name.last.to_array());
            let Some(meta_sc) = meta_by_name.get(&key) else {
                return Err(CrownError::Unknown(
                    "Spend input is missing matching spend-condition metadata".to_string(),
                )
                .into());
            };
            let Some(wd) = witness_by_name.get(&key) else {
                return Err(CrownError::Unknown(
                    "Spend input is missing matching witness entry".to_string(),
                )
                .into());
            };

            if spend1.witness.lock_merkle_proof != wd.lock_merkle_proof
                || *meta_sc != spend1.witness.lock_merkle_proof.spend_condition()
            {
                return Err(CrownError::Unknown(
                    "Input metadata spend condition does not match spend LockMerkleProof"
                        .to_string(),
                )
                .into());
            }

            Self::verify_lock_merkle_proof(&spend1.witness.lock_merkle_proof, &note_name.first)?;

            let has_multisig_pkh = meta_sc
                .0
                .iter()
                .any(|lp| matches!(lp, LockPrimitive::Pkh(pkh) if pkh.m >= 2));
            if !has_multisig_pkh {
                return Err(CrownError::Unknown(
                    "Refusing to co-sign input without a multisig (m >= 2) PKH lock".to_string(),
                )
                .into());
            }

            let first_limbs = note_name.first.to_array();
            match expected_first_name {
                None => expected_first_name = Some(first_limbs),
                Some(prev) if prev != first_limbs => {
                    return Err(CrownError::Unknown(
                        "Refusing to co-sign transaction mixing inputs from different locks"
                            .to_string(),
                    )
                    .into());
                }
                Some(_) => {}
            }
        }

        Ok(())
    }

    fn decode_and_validate_tx_noun(
        transaction_noun: &Noun,
        space: &nockvm::noun::NounSpace,
        require_multisig: bool,
    ) -> Result<(), NockAppError> {
        use nockchain_types::tx_engine::v1::tx::Transaction;
        use noun_serde::NounDecode;

        let Transaction::V1(tx) = Transaction::from_noun(transaction_noun, space)
            .map_err(|e| CrownError::Unknown(format!("Invalid transaction payload: {e}")))?;
        if require_multisig {
            Self::validate_multisig_transaction_for_signing(&tx)
        } else {
            Self::validate_transaction_for_display(&tx)
        }
    }

    /// Displays a transaction file contents.
    ///
    /// # Arguments
    ///
    /// * `transaction_path` - Path to the transaction file to display
    fn show_tx(transaction_path: &str) -> CommandNoun<NounSlab> {
        // Read and decode the transaction file
        let transaction_data = fs::read(transaction_path)
            .map_err(|e| CrownError::Unknown(format!("Failed to read transaction file: {}", e)))?;

        let mut slab = NounSlab::new();
        let transaction_noun = slab.cue_into(transaction_data.as_bytes()?).map_err(|e| {
            CrownError::Unknown(format!("Failed to decode transaction data: {}", e))
        })?;
        let space = slab.noun_space();
        Self::decode_and_validate_tx_noun(&transaction_noun, &space, false)?;

        Self::wallet("show-tx", &[transaction_noun], Operation::Poke, &mut slab)
    }

    /// Lists all addresses nested under the active master address.
    fn list_active_addresses() -> CommandNoun<NounSlab> {
        let mut slab = NounSlab::new();
        Self::wallet("list-active-addresses", &[], Operation::Poke, &mut slab)
    }

    /// Sets the active master address.
    fn set_active_master_address(address_b58: &str) -> CommandNoun<NounSlab> {
        let mut slab = NounSlab::new();
        let address_noun = make_tas(&mut slab, address_b58).as_noun();
        Self::wallet(
            "set-active-master-address",
            &[address_noun],
            Operation::Poke,
            &mut slab,
        )
    }

    /// Lists known master addresses.
    fn list_master_addresses() -> CommandNoun<NounSlab> {
        let mut slab = NounSlab::new();
        Self::wallet("list-master-addresses", &[], Operation::Poke, &mut slab)
    }

    /// Lists notes by public key
    fn list_notes_by_address(pubkey: &str) -> CommandNoun<NounSlab> {
        let mut slab = NounSlab::new();
        let pubkey_noun = make_tas(&mut slab, pubkey).as_noun();
        Self::wallet(
            "list-notes-by-address",
            &[pubkey_noun],
            Operation::Poke,
            &mut slab,
        )
    }

    /// Lists notes by public key in CSV format
    fn list_notes_by_address_csv(pubkey: &str) -> CommandNoun<NounSlab> {
        let mut slab = NounSlab::new();
        let pubkey_noun = make_tas(&mut slab, pubkey).as_noun();
        Self::wallet(
            "list-notes-by-address-csv",
            &[pubkey_noun],
            Operation::Poke,
            &mut slab,
        )
    }

    /// Shows the aggregate wallet balance summary.
    fn show_balance() -> CommandNoun<NounSlab> {
        let mut slab = NounSlab::new();

        let balance_tag = make_tas(&mut slab, "balance").as_noun();
        let path_noun = Cell::new(&mut slab, balance_tag, D(0)).as_noun();

        Self::wallet("show", &[path_noun], Operation::Poke, &mut slab)
    }

    /// Shows the seed phrase for the current master key.
    fn show_seed_phrase() -> CommandNoun<NounSlab> {
        let mut slab = NounSlab::new();
        Self::wallet("show-seed-phrase", &[], Operation::Poke, &mut slab)
    }

    /// Shows the master public key.
    fn show_master_pubkey() -> CommandNoun<NounSlab> {
        let mut slab = NounSlab::new();
        Self::wallet("show-master-zpub", &[], Operation::Poke, &mut slab)
    }

    /// Shows the master private key.
    fn show_master_privkey() -> CommandNoun<NounSlab> {
        let mut slab = NounSlab::new();
        Self::wallet("show-master-zprv", &[], Operation::Poke, &mut slab)
    }

    /// Shows the raw master private key as base58.
    fn show_master_prv() -> CommandNoun<NounSlab> {
        let mut slab = NounSlab::new();
        Self::wallet("show-master-prv", &[], Operation::Poke, &mut slab)
    }

    /// Shows the key tree structure.
    fn show_key_tree(include_values: bool) -> CommandNoun<NounSlab> {
        let mut slab = NounSlab::new();
        let include_values_noun = if include_values { YES } else { NO };
        Self::wallet(
            "show-key-tree",
            &[include_values_noun],
            Operation::Poke,
            &mut slab,
        )
    }

    fn parse_sign_key_components(
        index_str: &str,
        hardened_str: Option<&str>,
    ) -> Result<(u64, bool), NockAppError> {
        let index = index_str.trim().parse::<u64>().map_err(|err| {
            CrownError::Unknown(format!("Invalid key index '{}': {}", index_str.trim(), err))
        })?;
        if index >= 2 << 31 {
            return Err(CrownError::Unknown("Key index must not exceed 2^31 - 1".into()).into());
        }
        let hardened = if let Some(flag) = hardened_str {
            Self::parse_boolish(flag)?
        } else {
            false
        };
        Ok((index, hardened))
    }

    /// Parses permissive bool-like hardened flags used by CLI sign-key input.
    fn parse_boolish(flag: &str) -> Result<bool, NockAppError> {
        match flag {
            "true" | "t" | "1" | "yes" | "y" => Ok(true),
            "false" | "f" | "0" | "no" | "n" => Ok(false),
            _ => Err(CrownError::Unknown(format!(
                "Invalid hardened value '{}', expected true/false",
                flag
            ))
            .into()),
        }
    }

    /// Parses comma-separated `index:hardened` sign-key tuples from CLI input.
    fn parse_sign_keys(sign_keys_str: &str) -> Result<Vec<(u64, bool)>, NockAppError> {
        let mut sign_keys = Vec::new();
        for piece in sign_keys_str.split(',') {
            let trimmed = piece.trim();
            if trimmed.is_empty() {
                continue;
            }
            let parts: Vec<&str> = trimmed.split(':').collect();
            if parts.len() != 2 {
                return Err(CrownError::Unknown(format!(
                    "Invalid sign key '{}', expected index:hardened",
                    trimmed
                ))
                .into());
            }
            sign_keys.push(Self::parse_sign_key_components(parts[0], Some(parts[1]))?);
        }
        if sign_keys.is_empty() {
            return Err(
                CrownError::Unknown("At least one sign key must be provided".to_string()).into(),
            );
        }
        Ok(sign_keys)
    }

    /// Parses comma-separated base58 pubkey hashes for multisig watch import.
    fn parse_pubkey_hashes(pubkeys_str: &str) -> Result<Vec<Hash>, NockAppError> {
        let pubkeys: Vec<Hash> = pubkeys_str
            .split(',')
            .map(|s| {
                let trimmed = s.trim();
                if trimmed.is_empty() {
                    return Err(NockAppError::from(CrownError::Unknown(
                        "Empty pubkey hash provided in list".into(),
                    )));
                }
                Hash::from_base58(trimmed).map_err(|err| {
                    NockAppError::from(CrownError::Unknown(format!(
                        "Invalid pubkey hash '{}': {}",
                        trimmed, err
                    )))
                })
            })
            .collect::<Result<Vec<Hash>, NockAppError>>()?;

        if pubkeys.is_empty() {
            return Err(
                CrownError::Unknown("At least one pubkey hash must be provided".into()).into(),
            );
        }

        Ok(pubkeys)
    }

    /// Signs a multisig transaction with provided key index/hardened tuples.
    fn sign_multisig_tx(
        transaction_path: &str,
        sign_keys_str: Option<&str>,
    ) -> CommandNoun<NounSlab> {
        let mut slab = NounSlab::new();

        let transaction_data = fs::read(transaction_path)
            .map_err(|e| CrownError::Unknown(format!("Failed to read transaction file: {}", e)))?;

        let transaction_noun = slab.cue_into(transaction_data.as_bytes()?).map_err(|e| {
            CrownError::Unknown(format!("Failed to decode transaction data: {}", e))
        })?;
        let space = slab.noun_space();
        Self::decode_and_validate_tx_noun(&transaction_noun, &space, true)?;

        let sign_keys_noun = if let Some(sign_keys_str) = sign_keys_str {
            let sign_keys = Self::parse_sign_keys(sign_keys_str)?;
            sign_keys
                .into_iter()
                .rev()
                .fold(D(0), |acc, (index, hardened)| {
                    let index_noun = D(index);
                    let hardened_noun = if hardened { YES } else { NO };
                    let pair = T(&mut slab, &[index_noun, hardened_noun]);
                    Cell::new(&mut slab, pair, acc).as_noun()
                })
        } else {
            SIG
        };

        Self::wallet(
            "sign-multisig-tx",
            &[transaction_noun, sign_keys_noun],
            Operation::Poke,
            &mut slab,
        )
    }

    #[allow(dead_code)]
    /// Displays a multisig transaction payload without signing.
    fn show_multisig_tx(transaction_path: &str) -> CommandNoun<NounSlab> {
        let mut slab = NounSlab::new();

        let transaction_data = fs::read(transaction_path)
            .map_err(|e| CrownError::Unknown(format!("Failed to read transaction file: {}", e)))?;

        let transaction_noun = slab.cue_into(transaction_data.as_bytes()?).map_err(|e| {
            CrownError::Unknown(format!("Failed to decode transaction data: {}", e))
        })?;
        let space = slab.noun_space();
        Self::decode_and_validate_tx_noun(&transaction_noun, &space, false)?;

        Self::wallet(
            "show-multisig-tx",
            &[transaction_noun],
            Operation::Poke,
            &mut slab,
        )
    }
}

/// Returns wallet data directory path, creating it if missing.
pub async fn wallet_data_dir() -> Result<PathBuf, NockAppError> {
    let wallet_data_dir = system_data_dir().join("wallet");
    if !wallet_data_dir.exists() {
        tokio_fs::create_dir_all(&wallet_data_dir)
            .await
            .map_err(|e| {
                CrownError::Unknown(format!("Failed to create wallet data directory: {}", e))
            })?;
    }
    Ok(wallet_data_dir)
}

#[allow(dead_code)]
/// Confirms dangerous upper-bound timelock usage with explicit user acknowledgement.
fn confirm_upper_bound_warning() -> Result<(), NockAppError> {
    println!(
        "Warning: specifying an upper timelock bound will make the output unspendable after that height. Only use this feature if you know what you're doing."
    );
    print!("Type 'YES' to continue: ");
    io::stdout()
        .flush()
        .map_err(|e| CrownError::Unknown(format!("Failed to flush stdout: {}", e)))?;
    let mut response = String::new();
    io::stdin()
        .read_line(&mut response)
        .map_err(|e| CrownError::Unknown(format!("Failed to read confirmation: {}", e)))?;

    if response.trim() == "YES" {
        Ok(())
    } else {
        Err(CrownError::Unknown(
            "Aborted create-tx because upper bound was not confirmed with YES".into(),
        )
        .into())
    }
}

/// Collapses whitespace in a prompted seed phrase to single spaces. The result
/// is the only other heap copy of the phrase and is wiped on drop.
fn normalize_seed_phrase(seed: &str) -> Zeroizing<String> {
    let mut normalized = Zeroizing::new(String::with_capacity(seed.len()));
    for word in seed.split_whitespace() {
        if !normalized.is_empty() {
            normalized.push(' ');
        }
        normalized.push_str(word);
    }
    normalized
}

/// Normalizes watch input as either schnorr pubkey or hash base58 value.
fn normalize_watch_address(value: String) -> Result<Option<String>, NockAppError> {
    if value.len() >= SchnorrPubkey::BYTES_BASE58 {
        match SchnorrPubkey::from_base58(&value) {
            Ok(pubkey) => pubkey
                .to_base58()
                .map(Some)
                .map_err(|err| NockAppError::OtherError(err.to_string())),
            Err(err) => {
                warn!(
                    "Skipping invalid watch-only schnorr pubkey '{}': {}",
                    value, err
                );
                Ok(None)
            }
        }
    } else {
        match Hash::from_base58(&value) {
            Ok(hash) => Ok(Some(hash.to_base58())),
            Err(err) => {
                warn!("Skipping invalid watch-only hash '{}': {}", value, err);
                Ok(None)
            }
        }
    }
}

#[allow(dead_code)]
/// Normalizes a first-name hash and filters invalid values.
fn normalize_first_name(value: String) -> Result<Option<String>, NockAppError> {
    match Hash::from_base58(&value) {
        Ok(hash) => Ok(Some(hash.to_base58())),
        Err(err) => {
            warn!("Skipping invalid first name '{}': {}", value, err);
            Ok(None)
        }
    }
}

/// Queries the public node for acceptance status of one transaction id.
async fn run_transaction_accepted(
    connection: &connection::ConnectionCli,
    tx_id: &str,
) -> Result<(), NockAppError> {
    if connection.client != ClientType::Public {
        return Err(NockAppError::OtherError(
            "transaction-accepted command requires the public client (--client public)".to_string(),
        ));
    }

    let endpoint = connection.public_grpc_server_addr.to_string();
    let mut client = public_nockchain::PublicNockchainGrpcClient::connect(endpoint.clone())
        .await
        .map_err(|err| {
            NockAppError::OtherError(format!(
                "Failed to connect to public Nockchain gRPC server at {}: {}",
                endpoint, err
            ))
        })?;

    Hash::from_base58(tx_id).map_err(|_| {
        NockAppError::OtherError(format!(
            "Invalid transaction ID (expected base58-encoded hash): {}",
            tx_id
        ))
    })?;

    let request = PbBase58Hash {
        hash: tx_id.to_string(),
    };

    let response = client.transaction_accepted(request).await.map_err(|err| {
        NockAppError::OtherError(format!(
            "Transaction accepted query failed for {}: {}",
            tx_id, err
        ))
    })?;

    let accepted = match response.result {
        Some(transaction_accepted_response::Result::Accepted(value)) => value,
        Some(transaction_accepted_response::Result::Error(err)) => {
            return Err(NockAppError::OtherError(format!(
                "Transaction accepted query returned error code {}: {}",
                err.code, err.message
            )))
        }
        None => {
            return Err(NockAppError::OtherError(
                "Transaction accepted query returned an empty result".to_string(),
            ))
        }
    };

    let markdown = format_transaction_accepted_markdown(tx_id, accepted);
    let skin = MadSkin::default_dark();
    println!("{}", skin.term_text(&markdown));

    Ok(())
}

/// Reports a transaction's true lifecycle status by asking the node's block
/// explorer where it lives: confirmed in a block (with height + confirmation
/// depth against the current tip), pending in the mempool, or unknown.
///
/// This is the honest counterpart to `tx-accepted`, whose peek only checks
/// mempool/raw-tx presence and cannot tell "in the mempool" from "mined".
async fn run_tx_status(
    connection: &connection::ConnectionCli,
    tx_id: &str,
    wait: bool,
    timeout_secs: u64,
) -> Result<(), NockAppError> {
    if connection.client != ClientType::Public {
        return Err(NockAppError::OtherError(
            "tx-status command requires the public client (--client public)".to_string(),
        ));
    }

    Hash::from_base58(tx_id).map_err(|_| {
        NockAppError::OtherError(format!(
            "Invalid transaction ID (expected base58-encoded hash): {}",
            tx_id
        ))
    })?;

    let endpoint = connection.public_grpc_server_addr.to_string();
    let mut client = public_nockchain::PublicNockchainGrpcClient::connect(endpoint.clone())
        .await
        .map_err(|err| {
            NockAppError::OtherError(format!(
                "Failed to connect to public Nockchain gRPC server at {}: {}",
                endpoint, err
            ))
        })?;

    const POLL_INTERVAL_SECS: u64 = 5;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(timeout_secs);
    let skin = MadSkin::default_dark();

    loop {
        let (markdown, confirmed) = fetch_tx_status_markdown(&mut client, tx_id).await?;

        if confirmed || !wait {
            println!("{}", skin.term_text(&markdown));
            return Ok(());
        }

        // --wait and still pending/unknown: report progress, then poll again
        // until confirmed or the deadline passes.
        if std::time::Instant::now() >= deadline {
            println!("{}", skin.term_text(&markdown));
            return Err(NockAppError::OtherError(format!(
                "tx-status: {} did not confirm within {}s",
                tx_id, timeout_secs
            )));
        }
        info!(
            "tx-status: {} not yet confirmed, polling again in {}s...",
            tx_id, POLL_INTERVAL_SECS
        );
        tokio::time::sleep(std::time::Duration::from_secs(POLL_INTERVAL_SECS)).await;
    }
}

/// Fetches a transaction's lifecycle status as a rendered markdown block.
/// Returns `(markdown, is_confirmed)` so callers can poll on the boolean.
async fn fetch_tx_status_markdown(
    client: &mut public_nockchain::PublicNockchainGrpcClient,
    tx_id: &str,
) -> Result<(String, bool), NockAppError> {
    let tx_hash = PbBase58Hash {
        hash: tx_id.to_string(),
    };

    // 1) Is it confirmed in a block? The explorer returns Some((height, block))
    //    once the tx is mined, and None while it is pending or unknown.
    let block = client
        .get_transaction_block(tx_hash.clone())
        .await
        .map_err(|err| {
            NockAppError::OtherError(format!(
                "tx-status: get_transaction_block failed for {}: {}",
                tx_id, err
            ))
        })?;

    if let Some((height, block_id)) = block {
        // Depth against the current tip; fall back to the inclusion height if
        // the tip lookup fails so we still report a sensible >=1 confirmation.
        let tip = client.explorer_heaviest_height().await.unwrap_or(height);
        let confirmations = tip.saturating_sub(height).saturating_add(1);
        let markdown = [
            "## Transaction Status".to_string(),
            format!("- tx id: `{}`", tx_id),
            "- status: **confirmed** (mined into a block)".to_string(),
            format!("- block height: {}", height),
            format!("- block id: `{}`", block_id.to_base58()),
            format!("- confirmations: {} (tip at height {})", confirmations, tip),
        ]
        .join("\n");
        return Ok((markdown, true));
    }

    // Not in a block: distinguish "sitting in the mempool" from "the node has
    // never heard of it" so the user knows whether to (re)broadcast.
    let in_mempool = match client.transaction_accepted(tx_hash).await {
        Ok(resp) => matches!(
            resp.result,
            Some(transaction_accepted_response::Result::Accepted(true))
        ),
        Err(_) => false,
    };
    let markdown = if in_mempool {
        [
            "## Transaction Status".to_string(),
            format!("- tx id: `{}`", tx_id),
            "- status: **pending** (in the node mempool, not yet mined)".to_string(),
            "- next: a miner must include it. If it has been pending a while, re-run `send-tx <file>` to re-broadcast (txs age out of network mempools).".to_string(),
        ]
        .join("\n")
    } else {
        [
            "## Transaction Status".to_string(),
            format!("- tx id: `{}`", tx_id),
            "- status: **unknown to node** (not in a block and not in the mempool)".to_string(),
            "- next: submit it with `send-tx <file>`.".to_string(),
        ]
        .join("\n")
    };
    Ok((markdown, false))
}

/// Renders a compact markdown summary for transaction acceptance status.
fn format_transaction_accepted_markdown(tx_id: &str, accepted: bool) -> String {
    let status_line = if accepted {
        "- status: **accepted by node**"
    } else {
        "- status: **not yet accepted**"
    };

    [
        "## Transaction Acceptance".to_string(),
        format!("- tx id: `{}`", tx_id),
        status_line.to_string(),
    ]
    .join("\n")
}

/// Builds an atom from raw bytes using indirect atom allocation.
pub fn from_bytes(stack: &mut NounSlab, bytes: &[u8]) -> Atom {
    unsafe {
        let mut tas_atom = IndirectAtom::new_raw_bytes(stack, bytes.len(), bytes.as_ptr());
        tas_atom.normalize_as_atom_stack()
    }
}
