//! Betanet account history is a single decoded list request per wallet.
use super::{Thru, addresses, proto};
use crate::activity::{Transaction, TransactionDetails, TransactionStatus};
use anyhow::{Context, Result, ensure};
use rust_decimal::Decimal;

impl Thru {
    pub(super) async fn recent_activity(
        &self,
        wallet: &str,
        limit: usize,
    ) -> Result<Vec<Transaction>> {
        ensure!((1..=500).contains(&limit), "Invalid activity count");
        self.ensure_network().await?;
        let response: proto::ListTransactionsForAccountResponse = self
            .query(
                "ListTransactionsForAccount",
                proto::ListTransactionsForAccountRequest {
                    account: Some(proto::Pubkey {
                        value: addresses::decode(wallet)?.to_vec(),
                    }),
                    page: Some(proto::PageRequest {
                        page_size: Some(limit as u32),
                        page_token: None,
                    }),
                },
            )
            .await?;
        response
            .transactions
            .into_iter()
            .map(|transaction| parse_transaction(wallet, transaction))
            .collect()
    }
    pub(super) async fn activity_details(
        &self,
        wallet: &str,
        signature: &str,
    ) -> Result<Transaction> {
        self.ensure_network().await?;
        let transaction: proto::Transaction = self
            .query(
                "GetTransaction",
                proto::TransactionRequest {
                    signature: Some(proto::Signature {
                        value: addresses::decode_signature(signature)?,
                    }),
                    view: 4,
                    min_consensus: 3,
                },
            )
            .await?;
        let parsed = parse_transaction(wallet, transaction)?;
        ensure!(
            parsed.signature == signature,
            "Thru returned a different transaction"
        );
        Ok(parsed)
    }
}
fn parse_transaction(wallet: &str, transaction: proto::Transaction) -> Result<Transaction> {
    let signature = addresses::encode_signature(
        &transaction
            .signature
            .context("Missing Thru transaction signature")?
            .value,
    )?;
    let mut details = TransactionDetails::default();
    if let Some(header) = transaction.header {
        ensure!(
            header.chain_id == 0 || header.chain_id == 2,
            "Thru transaction is from a different network"
        );
        details.fee = header.fee.map(|fee| {
            format!(
                "{} THRU",
                Decimal::from(fee) / Decimal::from(100_000_000u64)
            )
        });
        if let Some(payer) = header.fee_payer_pubkey {
            let payer = address(&payer)?;
            if payer == wallet {
                details.wallet_signed = Some(true);
            }
        }
        if let Some(program) = header.program_pubkey {
            details.programs.push(address(&program)?);
        }
    }
    let status = match transaction.execution_result {
        None => TransactionStatus::Unknown,
        Some(result)
            if result.vm_error != 0
                || result.user_error_code != 0
                || result.execution_result != 0 =>
        {
            details.error = Some(format!(
                "VM error {} · user code {} · execution result {}",
                result.vm_error, result.user_error_code, result.execution_result
            ));
            TransactionStatus::Failed
        }
        Some(_) => TransactionStatus::Success,
    };
    let summary = if details
        .programs
        .first()
        .is_some_and(|p| p == addresses::TOKEN_PROGRAM)
    {
        "Token Program interaction"
    } else {
        "Program interaction"
    };
    Ok(Transaction {
        signature,
        slot: Some(transaction.slot.context("Missing Thru transaction slot")?),
        block_offset: transaction.block_offset,
        // The list has no block timestamp. Do not request 50 block headers or
        // invent capture times; the UI displays the actual execution slot.
        at: None,
        status,
        summary: summary.into(),
        details: Some(details),
    })
}
fn address(key: &proto::Pubkey) -> Result<String> {
    Ok(addresses::encode(
        &key.value
            .as_slice()
            .try_into()
            .context("Invalid Thru transaction public key")?,
    ))
}
