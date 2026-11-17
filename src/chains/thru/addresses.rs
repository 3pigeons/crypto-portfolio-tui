//! Thru addresses are case-sensitive base64url public keys with an additive
//! checksum, not Solana base58 or EVM hexadecimal addresses.
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE};
use sha2::{Digest, Sha256};

pub const TOKEN_PROGRAM: &str = "taTOKEN7TE2HRGzqz7EjLibc6ieCwuXys5Bhb2-Sq8ZZ_1";
pub const WTHRU_MINT: &str = "tafHKrDiuT82jF-aWYs5t1HLIoLiNeduKAfUEm2cNORmd2";
pub const NATIVE_THRU: &str = "native:thru:betanet";
pub const CLOB_PROGRAM: &str = "taCLOBcFk1PT8JTHQM1LzsyK6HLv1YkSJKZ2ZyIxo8fiTe";
pub const AMM_PROGRAM: &str = "taAMMx8gG44RcOyRqNYZ55pDaAJoGS0R8kPYxBN96sO8kD";

pub(super) fn program_address(program: &[u8; 32], seed: &[u8; 32]) -> [u8; 32] {
    Sha256::new()
        .chain_update(program)
        .chain_update([0])
        .chain_update(seed)
        .finalize()
        .into()
}

pub fn decode(value: &str) -> Result<[u8; 32]> {
    ensure!(
        value.len() == 46 && value.starts_with("ta"),
        "Invalid Thru address format"
    );
    let bytes = URL_SAFE
        .decode(&value[2..])
        .context("Invalid Thru address encoding")?;
    ensure!(bytes.len() == 33, "Invalid Thru public key length");
    let checksum = bytes[..32].iter().fold(0u8, |sum, b| sum.wrapping_add(*b));
    ensure!(bytes[32] == checksum, "Invalid Thru address checksum");
    Ok(bytes[..32].try_into().unwrap())
}

pub fn encode(value: &[u8; 32]) -> String {
    let mut bytes = value.to_vec();
    bytes.push(value.iter().fold(0u8, |sum, b| sum.wrapping_add(*b)));
    format!("ta{}", URL_SAFE.encode(bytes))
}

/// SDK derivation: SHA256(program || ephemeral=false || SHA256(owner || mint || seed=0)).
pub(super) fn token_account(owner: &[u8; 32], mint: &[u8; 32]) -> [u8; 32] {
    let seed = Sha256::new()
        .chain_update(owner)
        .chain_update(mint)
        .chain_update([0u8; 32])
        .finalize();
    Sha256::new()
        .chain_update(decode(TOKEN_PROGRAM).unwrap())
        .chain_update([0])
        .chain_update(seed)
        .finalize()
        .into()
}

/// Thru signatures append a big-endian 16-bit additive checksum to 64 bytes.
pub fn encode_signature(signature: &[u8]) -> Result<String> {
    ensure!(signature.len() == 64, "Invalid Thru signature length");
    let checksum = signature.iter().map(|b| u16::from(*b)).sum::<u16>();
    let mut bytes = signature.to_vec();
    bytes.extend_from_slice(&checksum.to_be_bytes());
    Ok(format!("ts{}", URL_SAFE.encode(bytes)))
}
pub fn decode_signature(signature: &str) -> Result<Vec<u8>> {
    ensure!(
        signature.len() == 90 && signature.starts_with("ts"),
        "Invalid Thru signature format"
    );
    let bytes = URL_SAFE
        .decode(&signature[2..])
        .context("Invalid Thru signature encoding")?;
    ensure!(bytes.len() == 66, "Invalid Thru signature length");
    let raw = &bytes[..64];
    ensure!(
        encode_signature(raw)? == signature,
        "Invalid Thru signature checksum"
    );
    Ok(raw.to_vec())
}
