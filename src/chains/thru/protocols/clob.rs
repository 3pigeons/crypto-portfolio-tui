//! Spot free balances plus resting-order escrow. Prices follow the SDK's
//! circular cbook levels; expired orders still own escrow until removed.
use super::{Claim, Collected, Draft, Kind, layout::*};
use crate::chains::thru::{Thru, accounts::Account, addresses};
use anyhow::{Result, ensure};
use num_bigint::BigInt;
use std::collections::{BTreeMap, BTreeSet};

// Linked lists terminate at zero. The SDK's 0xfffff CLOB_NULL_INDEX is
// the instruction sentinel for allocating a seat, not an arena list pointer.
const NULL: u32 = 0;
const MASK: u64 = 0xfffff;
const MAX_PRICE: u64 = u64::MAX - 2 - ((1 << 24) - 16) / 8;
pub(super) struct Market {
    address: String,
    order: String,
    bids: String,
    asks: String,
    base: String,
    quote: String,
    lot: u64,
    tick: u64,
    seats: Vec<Seat>,
}
struct Seat {
    index: u32,
    wallet: String,
    base: u64,
    quote: u64,
    head: u32,
}
impl Market {
    pub fn parse(address: &str, data: &[u8], thru: &Thru) -> Result<Self> {
        ensure!(
            data.len() >= 320 && (data.len() - 320).is_multiple_of(64),
            "Unsupported Thru CLOB seat arena layout"
        );
        let lot = u64_at(data, 8)?;
        let tick = u64_at(data, 16)?;
        ensure!(lot > 0 && tick > 0, "Invalid Thru CLOB lot/tick size");
        let mut seats = Vec::new();
        for (index, data) in data[320..].chunks_exact(64).enumerate() {
            if index == 0 || u64_at(data, 56)? == 0 {
                continue;
            } // reserved seatless slot
            let wallet = key(data, 0)?;
            if !thru
                .config
                .wallets
                .iter()
                .any(|owner| owner.address == wallet)
            {
                continue;
            }
            let base = u64_at(data, 32)?;
            let quote = u64_at(data, 40)?;
            let head = u32_at(data, 48)?;
            if base != 0 || quote != 0 || head != NULL {
                seats.push(Seat {
                    index: (index + 1).try_into()?,
                    wallet,
                    base,
                    quote,
                    head,
                });
            }
        }
        Ok(Self {
            address: address.into(),
            order: key(data, 32)?,
            bids: key(data, 64)?,
            asks: key(data, 96)?,
            base: key(data, 128)?,
            quote: key(data, 160)?,
            lot,
            tick,
            seats,
        })
    }
    pub fn dependencies(&self, out: &mut BTreeSet<String>) {
        if self.seats.is_empty() {
            return;
        }
        out.extend([self.base.clone(), self.quote.clone()]);
        out.extend(self.large_dependencies());
    }
    pub fn large_dependencies(&self) -> Vec<String> {
        if self.seats.iter().any(|seat| seat.head != NULL) {
            vec![self.order.clone(), self.bids.clone(), self.asks.clone()]
        } else {
            Vec::new()
        }
    }
    pub fn collect(self, accounts: &BTreeMap<String, Account>, out: &mut Collected) -> Result<()> {
        if self.seats.is_empty() {
            return Ok(());
        }
        // market_authority controls administration. Custody belongs to the
        // canonical program, which signs token transfers for its vaults.
        let base = vault(accounts, &self.base, addresses::CLOB_PROGRAM)?;
        let quote = vault(accounts, &self.quote, addresses::CLOB_PROGRAM)?;
        ensure!(
            self.base != self.quote && base.mint != quote.mint,
            "Invalid Thru CLOB vault pair"
        );
        let mut escrow = BTreeMap::<u32, (BigInt, BigInt)>::new();
        if self.seats.iter().any(|seat| seat.head != NULL) {
            let orders = owned(accounts, &self.order, addresses::CLOB_PROGRAM)?;
            ensure!(
                orders.len() >= 72 && (orders.len() - 72).is_multiple_of(64),
                "Unsupported Thru CLOB order arena"
            );
            let mut booked = BTreeSet::new();
            let mut wallet_orders = BTreeSet::new();
            for (buy, book) in [(true, &self.bids), (false, &self.asks)] {
                let book = owned(accounts, book, addresses::CLOB_PROGRAM)?;
                ensure!(
                    book.len() >= 24 && (book.len() - 16).is_multiple_of(8),
                    "Unsupported Thru CLOB book"
                );
                let count = (book.len() - 16) / 8;
                let best = u32_at(book, 4)? as usize;
                let price = u64_at(book, 8)?;
                ensure!(best < count, "Invalid Thru CLOB best level");
                for level in 0..count {
                    let mut index = u32_at(book, 16 + level * 8)?;
                    let tail = u32_at(book, 20 + level * 8)?;
                    if index == NULL {
                        ensure!(tail == NULL, "Inconsistent Thru CLOB empty level");
                        continue;
                    }
                    ensure!(
                        price != u64::MAX,
                        "Thru CLOB nonempty level has empty price"
                    );
                    let circular = price
                        .checked_add(((level + count - best) % count) as u64)
                        .ok_or_else(|| anyhow::anyhow!("Thru CLOB price overflow"))?;
                    let ticks = if buy {
                        MAX_PRICE
                            .checked_sub(circular)
                            .ok_or_else(|| anyhow::anyhow!("Invalid Thru CLOB bid price"))?
                    } else {
                        circular
                    };
                    ensure!(ticks > 0, "Invalid Thru CLOB zero order price");
                    let mut previous = NULL;
                    loop {
                        ensure!(booked.insert(index), "Repeated/cyclic Thru CLOB order");
                        let order = order(orders, index)?;
                        let level_ptrs = u64_at(order, 8)?;
                        ensure!(
                            ((level_ptrs >> 20) & MASK) as u32 == previous
                                && ((level_ptrs >> 40) & MASK) as usize == level,
                            "Thru CLOB order level links mismatch"
                        );
                        let seat = ((u64_at(order, 0)? >> 40) & MASK) as u32;
                        if self.seats.iter().any(|owned| owned.index == seat) {
                            wallet_orders.insert(index);
                            let quantity = BigInt::from(u64_at(order, 16)?) * self.lot;
                            let amounts = escrow.entry(seat).or_default();
                            if buy {
                                amounts.1 += quantity * self.tick * ticks;
                            } else {
                                amounts.0 += quantity;
                            }
                        }
                        let next = (level_ptrs & MASK) as u32;
                        if next == NULL {
                            ensure!(tail == index, "Thru CLOB order level tail mismatch");
                            break;
                        }
                        previous = index;
                        index = next;
                    }
                }
            }
            let mut linked = BTreeSet::new();
            for seat in &self.seats {
                let mut index = seat.head;
                let mut previous = NULL;
                while index != NULL {
                    ensure!(linked.insert(index), "Repeated/cyclic Thru CLOB seat order");
                    let order = order(orders, index)?;
                    let links = u64_at(order, 0)?;
                    ensure!(
                        ((links >> 40) & MASK) as u32 == seat.index
                            && ((links >> 20) & MASK) as u32 == previous,
                        "Thru CLOB order seat/previous link mismatch"
                    );
                    previous = index;
                    index = (links & MASK) as u32;
                }
            }
            ensure!(
                linked == wallet_orders,
                "Thru CLOB seat/book order coverage mismatch"
            );
        }
        let mut total_base = BigInt::from(0);
        let mut total_quote = BigInt::from(0);
        for seat in self.seats {
            let (locked_base, locked_quote) = escrow.remove(&seat.index).unwrap_or_default();
            total_base += BigInt::from(seat.base) + &locked_base;
            total_quote += BigInt::from(seat.quote) + &locked_quote;
            for (side, mint, free, locked, vault) in [
                ("base", base.mint, seat.base, locked_base, &self.base),
                ("quote", quote.mint, seat.quote, locked_quote, &self.quote),
            ] {
                let amount = BigInt::from(free) + &locked;
                if amount == BigInt::from(0) {
                    continue;
                }
                let mint = addresses::encode(&mint);
                let details = format!(
                    "Market {} · seat {} · {side} balance\n\
     Free {free} atoms · resting-order escrow {locked} atoms\n\
     Expired but unremoved orders retain their escrow. Pool vault balances are not counted as wallet assets. Betanet balances remain unpriced.",
                    self.address, seat.index
                );
                out.drafts.push(Draft {
                    kind: Kind::Clob,
                    wallet: seat.wallet.clone(),
                    id: format!("{}:seat:{}:{side}", self.address, seat.index),
                    name: format!("CLOB {side} · seat {}", seat.index),
                    denomination: mint.clone(),
                    raw: Some(amount),
                    claims: vec![
                        Claim {
                            mint: mint.clone(),
                            raw: BigInt::from(free),
                            kind: "free",
                        },
                        Claim {
                            mint,
                            raw: locked,
                            kind: "order_escrow",
                        },
                    ],
                    accounts: vec![
                        self.address.clone(),
                        vault.clone(),
                        self.order.clone(),
                        self.bids.clone(),
                        self.asks.clone(),
                    ],
                    details,
                    error: None,
                });
            }
        }
        ensure!(
            total_base <= BigInt::from(base.amount) && total_quote <= BigInt::from(quote.amount),
            "Thru CLOB owned claims exceed vault balances"
        );
        Ok(())
    }
}
fn order(data: &[u8], index: u32) -> Result<&[u8]> {
    ensure!(
        index > 0 && index < MASK as u32,
        "Invalid Thru CLOB order index"
    );
    let offset = 72 + (index as usize - 1) * 64;
    let value = data
        .get(offset..offset + 64)
        .ok_or_else(|| anyhow::anyhow!("Thru CLOB order index outside arena"))?;
    ensure!(
        i64::from_le_bytes(bytes(value, 56)?) != 0,
        "Thru CLOB referenced order is free"
    );
    Ok(value)
}
