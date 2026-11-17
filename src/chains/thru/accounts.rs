//! Checked native metadata and canonical Token Program layouts. Field order is
//! from the official account metadata and TokenProgramAccount ABI (74/116 bytes).
use super::{Thru, addresses, proto};
use anyhow::{Context, Result, ensure};
use std::collections::{BTreeMap, BTreeSet};

pub(super) const TOKEN_ACCOUNT_SIZE: usize = 74;
pub(super) const MINT_ACCOUNT_SIZE: usize = 116;

#[derive(Clone)]
pub(super) struct Account {
    pub owner: [u8; 32],
    pub balance: u64,
    pub flags: u8,
    pub data: Vec<u8>,
}
impl Account {
    fn decode(raw: proto::RawAccount, slot: u64) -> Result<Self> {
        let m = &raw.raw_meta;
        ensure!(
            m.len() == 64 && m[..2] == [0xa3, 0xc7] && m[2] == 1,
            "Unsupported Thru account metadata"
        );
        // All eight flag bits are assigned; 0x80 is the native-receipt opt-in
        // introduced with the current betanet deployment.
        let context = raw
            .version_context
            .context("Missing Thru account version context")?;
        let written = context.slot.context("Missing Thru account version slot")?;
        ensure!(
            written <= slot,
            "Thru returned account data newer than the requested slot"
        );
        let seq = u64::from_le_bytes(m[8..16].try_into().unwrap());
        ensure!(
            context.seq == Some(seq),
            "Thru account sequence/context mismatch"
        );
        let data_size = u32::from_le_bytes(m[4..8].try_into().unwrap()) as usize;
        // Empty native accounts may omit this optional protobuf field.
        let data = match raw.raw_data {
            Some(data) => data,
            None if data_size == 0 => Vec::new(),
            None => anyhow::bail!("Missing Thru raw account data"),
        };
        ensure!(data.len() == data_size, "Incomplete Thru account data");
        Ok(Self {
            owner: m[16..48].try_into().unwrap(),
            balance: u64::from_le_bytes(m[48..56].try_into().unwrap()),
            flags: m[3],
            data,
        })
    }
    pub fn deleted(&self) -> bool {
        self.flags & 0x10 != 0
    }
    pub fn validate_program(&self) -> Result<()> {
        ensure!(
            !self.deleted() && self.flags & 1 != 0 && !self.data.is_empty(),
            "Invalid canonical Thru Token Program"
        );
        Ok(())
    }
    pub fn token(&self) -> Result<TokenAccount> {
        ensure!(
            self.owner == addresses::decode(addresses::TOKEN_PROGRAM)? && self.flags & 1 == 0,
            "Token account has an invalid program owner/type"
        );
        ensure!(
            self.data.len() == TOKEN_ACCOUNT_SIZE,
            "Unsupported Thru token account layout"
        );
        // Closing an allocation can zero its entire body, including the type.
        ensure!(
            self.data[0] == 2 || self.data.iter().all(|byte| *byte == 0),
            "Invalid Thru token account type"
        );
        ensure!(self.data[73] <= 1, "Invalid Thru frozen flag");
        Ok(TokenAccount {
            mint: self.data[1..33].try_into().unwrap(),
            owner: self.data[33..65].try_into().unwrap(),
            amount: u64::from_le_bytes(self.data[65..73].try_into().unwrap()),
            frozen: self.data[73] != 0,
        })
    }
    pub fn mint(&self) -> Result<Mint> {
        ensure!(
            !self.deleted()
                && self.owner == addresses::decode(addresses::TOKEN_PROGRAM)?
                && self.flags & 1 == 0,
            "Mint has an invalid program owner/type"
        );
        ensure!(
            self.data.len() == MINT_ACCOUNT_SIZE && self.data[0] == 1,
            "Unsupported Thru mint account layout"
        );
        ensure!(
            self.data[106] <= 1 && self.data[107] <= 8,
            "Invalid Thru mint metadata"
        );
        let symbol = String::from_utf8_lossy(&self.data[108..108 + usize::from(self.data[107])])
            .chars()
            .filter(|c| !c.is_control())
            .collect::<String>();
        Ok(Mint {
            decimals: self.data[1],
            symbol,
        })
    }
}
pub(super) struct TokenAccount {
    pub mint: [u8; 32],
    pub owner: [u8; 32],
    pub amount: u64,
    pub frozen: bool,
}
#[derive(Clone)]
pub(super) struct Mint {
    pub decimals: u8,
    pub symbol: String,
}

/// One collection's values and confirmed absences. Never retained across slots.
pub(super) struct Snapshot {
    pub slot: u64,
    pub accounts: BTreeMap<String, Account>,
    requested: BTreeSet<String>,
    large: BTreeSet<String>,
}
impl Snapshot {
    pub fn new(slot: u64) -> Self {
        Self {
            slot,
            accounts: BTreeMap::new(),
            requested: BTreeSet::new(),
            large: BTreeSet::new(),
        }
    }
    pub fn large(&mut self, keys: impl IntoIterator<Item = String>) {
        self.large.extend(keys);
    }
    fn batches(&self, reader: &Thru, keys: &BTreeSet<String>) -> Vec<Vec<String>> {
        let pending = keys
            .difference(&self.requested)
            .filter(|key| key.as_str() != addresses::TOKEN_PROGRAM);
        {
            let sizes = reader.account_sizes.lock().expect("Thru account sizes");
            crate::scheduling::pack(
                pending.map(|key| {
                    let size = if self.large.contains(key) {
                        sizes.get(key).copied().unwrap_or(256 * 1024)
                    } else {
                        128
                    };
                    (key.clone(), size.saturating_add(512))
                }),
                reader.config.account_batch_size,
                4 * 1024 * 1024,
            )
        }
    }
    /// Prefetch only when count AND byte planning predict no extra request.
    pub fn prefetch(&self, reader: &Thru, keys: &mut BTreeSet<String>, mints: &BTreeSet<String>) {
        let batches = self.batches(reader, keys);
        let Some(last) = batches.last() else { return };
        let spare = reader.config.account_batch_size - last.len();
        let extra: Vec<_> = mints.difference(keys).take(spare).cloned().collect();
        keys.extend(extra.iter().cloned());
        if self.batches(reader, keys).len() > batches.len() {
            for key in extra {
                keys.remove(&key);
            }
        }
    }
    pub async fn load(&mut self, reader: &Thru, keys: &BTreeSet<String>) -> Result<()> {
        let batches = self.batches(reader, keys);
        let mut pending: Vec<_> = batches.into_iter().rev().collect();
        while let Some(mut keys) = pending.pop() {
            match reader.read_account_batch(&keys, self.slot).await {
                Ok(accounts) => {
                    let mut sizes = reader.account_sizes.lock().expect("Thru account sizes");
                    for (key, account) in &accounts {
                        if self.large.contains(key) {
                            sizes.insert(key.clone(), account.data.len());
                        }
                    }
                    drop(sizes);
                    self.requested.extend(keys);
                    self.accounts.extend(accounts);
                }
                Err(error) if error.is::<super::rpc::ResponseTooLarge>() && keys.len() > 1 => {
                    // Only an actual oversized response permits splitting. A
                    // throttle/unavailable response never fans out into calls.
                    let right = keys.split_off(keys.len() / 2);
                    pending.push(right);
                    pending.push(keys);
                }
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
}

impl Thru {
    /// Validate the complete response before values or absences enter the scope.
    async fn read_account_batch(
        &self,
        keys: &[String],
        slot: u64,
    ) -> Result<BTreeMap<String, Account>> {
        let mut output = BTreeMap::new();
        let mut expected: BTreeSet<_> = keys.iter().cloned().collect();
        expected.insert(addresses::TOKEN_PROGRAM.into());
        let items = expected
            .iter()
            .map(|value| {
                Ok(proto::BatchItem {
                    address: Some(proto::Pubkey {
                        value: addresses::decode(value)?.to_vec(),
                    }),
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let response: proto::BatchResponse = self
            .query(
                "BatchGetRawAccounts",
                proto::BatchRequest {
                    items,
                    version_context: Some(proto::Version { slot: Some(slot) }),
                    view: 4,
                },
            )
            .await?;
        let mut seen = BTreeSet::new();
        for entry in response.accounts {
            ensure!(
                expected.contains(&entry.key) && seen.insert(entry.key.clone()),
                "Unexpected or duplicate Thru batch account"
            );
            let raw = entry.value.context("Missing Thru batch account value")?;
            let key = raw
                .address
                .as_ref()
                .context("Missing Thru batch account identity")?;
            ensure!(
                key.value == addresses::decode(&entry.key)?,
                "Thru batch key/account mismatch"
            );
            let account = Account::decode(raw, slot)?;
            if entry.key == addresses::TOKEN_PROGRAM {
                account.validate_program()?;
            } else {
                output.insert(entry.key, account);
            }
        }
        ensure!(
            seen.contains(addresses::TOKEN_PROGRAM),
            "Thru batch omitted the canonical program sentinel"
        );
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn metadata_prefetch_cannot_add_a_byte_limited_round() {
        let owner = addresses::encode(&[1; 32]);
        let config = toml::from_str(&format!(
            "account_batch_size=4\n[[wallets]]\nlabel='fixture'\naddress='{owner}'"
        ))
        .unwrap();
        let reader = Thru::new(config, crate::config::TokenFilter::default()).unwrap();
        let large = addresses::encode(&[2; 32]);
        let small = addresses::encode(&[3; 32]);
        let mint = addresses::encode(&[4; 32]);
        let mut snapshot = Snapshot::new(300);
        snapshot.large([large.clone()]);
        reader
            .account_sizes
            .lock()
            .unwrap()
            .insert(large.clone(), 4 * 1024 * 1024 - 2 * 512 - 128);
        let mut keys = BTreeSet::from([large, small]);
        let before = keys.clone();
        snapshot.prefetch(&reader, &mut keys, &BTreeSet::from([mint.clone()]));
        assert_eq!(
            keys, before,
            "unused metadata must not create another byte-limited batch"
        );
        reader.account_sizes.lock().unwrap().clear();
        snapshot.prefetch(&reader, &mut keys, &BTreeSet::from([mint.clone()]));
        assert!(
            keys.contains(&mint),
            "metadata should fill existing capacity when it fits"
        );
    }
}
