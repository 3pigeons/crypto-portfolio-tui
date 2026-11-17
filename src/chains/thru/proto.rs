//! Read-only subset of the official thru.{common,core,services}.v1 schemas,
//! checked against thru-grpc-client 0.4.4. Field tags and wire types are kept
//! verbatim; unused fields are skipped by prost. No Buf/protoc build dependency.
//! Source: <https://github.com/Unto-Labs/thru/tree/main/proto/thru>
use prost::Message;
use std::collections::BTreeMap;

#[derive(Clone, PartialEq, Message)]
pub struct Empty {}
#[derive(Clone, PartialEq, Message)]
pub struct Pubkey {
    #[prost(bytes = "vec", tag = "1")]
    pub value: Vec<u8>,
}
#[derive(Clone, PartialEq, Message)]
pub struct ChainInfo {
    #[prost(uint32, tag = "1")]
    pub chain_id: u32,
}
#[derive(Clone, PartialEq, Message)]
pub struct Height {
    #[prost(uint64, tag = "1")]
    pub finalized: u64,
}
#[derive(Clone, PartialEq, Message)]
pub struct Version {
    #[prost(uint64, optional, tag = "3")]
    pub slot: Option<u64>,
}
#[derive(Clone, PartialEq, Message)]
pub struct CurrentVersion {
    #[prost(message, optional, tag = "1")]
    pub current: Option<Empty>,
}
#[derive(Clone, PartialEq, Message)]
pub struct Timestamp {
    #[prost(int64, tag = "1")]
    pub seconds: i64,
    #[prost(int32, tag = "2")]
    pub nanos: i32,
}
#[derive(Clone, PartialEq, Message)]
pub struct BlockRequest {
    #[prost(uint64, tag = "1")]
    pub slot: u64,
    #[prost(int32, tag = "3")]
    pub view: i32,
    #[prost(int32, tag = "4")]
    pub min_consensus: i32,
}
#[derive(Clone, PartialEq, Message)]
pub struct BlockHeader {
    #[prost(uint64, tag = "1")]
    pub slot: u64,
    #[prost(message, optional, tag = "2")]
    pub block_hash: Option<Pubkey>,
    #[prost(message, optional, tag = "13")]
    pub block_time: Option<Timestamp>,
    #[prost(uint32, tag = "15")]
    pub chain_id: u32,
}
#[derive(Clone, PartialEq, Message)]
pub struct Block {
    #[prost(message, optional, tag = "1")]
    pub header: Option<BlockHeader>,
}
#[derive(Clone, PartialEq, Message)]
pub struct AccountContext {
    #[prost(uint64, optional, tag = "1")]
    pub slot: Option<u64>,
    #[prost(uint64, optional, tag = "3")]
    pub seq: Option<u64>,
}
#[derive(Clone, PartialEq, Message)]
pub struct RawAccount {
    #[prost(message, optional, tag = "1")]
    pub address: Option<Pubkey>,
    #[prost(bytes = "vec", tag = "2")]
    pub raw_meta: Vec<u8>,
    #[prost(bytes = "vec", optional, tag = "3")]
    pub raw_data: Option<Vec<u8>>,
    #[prost(message, optional, tag = "4")]
    pub version_context: Option<AccountContext>,
}
#[derive(Clone, PartialEq, Message)]
pub struct BatchItem {
    #[prost(message, optional, tag = "1")]
    pub address: Option<Pubkey>,
}
#[derive(Clone, PartialEq, Message)]
pub struct BatchRequest {
    #[prost(message, repeated, tag = "1")]
    pub items: Vec<BatchItem>,
    #[prost(message, optional, tag = "2")]
    pub version_context: Option<Version>,
    #[prost(int32, tag = "4")]
    pub view: i32,
}
// A protobuf map is a repeated key/value message on the wire. Retaining entries
// lets the application reject duplicate keys rather than silently overwrite.
#[derive(Clone, PartialEq, Message)]
pub struct BatchEntry {
    #[prost(string, tag = "1")]
    pub key: String,
    #[prost(message, optional, tag = "2")]
    pub value: Option<RawAccount>,
}
#[derive(Clone, PartialEq, Message)]
pub struct BatchResponse {
    #[prost(message, repeated, tag = "1")]
    pub accounts: Vec<BatchEntry>,
}
#[derive(Clone, PartialEq, Message)]
pub struct PageRequest {
    #[prost(uint32, optional, tag = "1")]
    pub page_size: Option<u32>,
    #[prost(string, optional, tag = "2")]
    pub page_token: Option<String>,
}
#[derive(Clone, PartialEq, Message)]
pub struct PageResponse {
    #[prost(string, optional, tag = "1")]
    pub next_page_token: Option<String>,
}
#[derive(Clone, PartialEq, Message)]
pub struct FilterValue {
    #[prost(bytes = "vec", optional, tag = "2")]
    pub bytes_value: Option<Vec<u8>>,
}
#[derive(Clone, PartialEq, Message)]
pub struct Filter {
    #[prost(string, optional, tag = "1")]
    pub expression: Option<String>,
    #[prost(btree_map = "string,message", tag = "2")]
    pub params: BTreeMap<String, FilterValue>,
}
#[derive(Clone, PartialEq, Message)]
pub struct ListAccountsRequest {
    #[prost(int32, tag = "1")]
    pub view: i32,
    #[prost(message, optional, tag = "2")]
    pub version_context: Option<CurrentVersion>,
    #[prost(message, optional, tag = "3")]
    pub filter: Option<Filter>,
    #[prost(message, optional, tag = "4")]
    pub page: Option<PageRequest>,
}
#[derive(Clone, PartialEq, Message)]
pub struct Account {
    #[prost(message, optional, tag = "1")]
    pub address: Option<Pubkey>,
}
#[derive(Clone, PartialEq, Message)]
pub struct ListAccountsResponse {
    #[prost(message, repeated, tag = "1")]
    pub accounts: Vec<Account>,
    #[prost(message, optional, tag = "2")]
    pub page: Option<PageResponse>,
}

// Account transaction history. Tags follow the official v1 transaction and
// QueryService schemas; unknown body/event fields are intentionally skipped.
#[derive(Clone, PartialEq, Message)]
pub struct Signature {
    #[prost(bytes = "vec", tag = "1")]
    pub value: Vec<u8>,
}
#[derive(Clone, PartialEq, Message)]
pub struct ListTransactionsForAccountRequest {
    #[prost(message, optional, tag = "1")]
    pub account: Option<Pubkey>,
    #[prost(message, optional, tag = "2")]
    pub page: Option<PageRequest>,
}
#[derive(Clone, PartialEq, Message)]
pub struct ListTransactionsForAccountResponse {
    #[prost(message, optional, tag = "1")]
    pub page: Option<PageResponse>,
    #[prost(message, repeated, tag = "2")]
    pub transactions: Vec<Transaction>,
}
#[derive(Clone, PartialEq, Message)]
pub struct TransactionHeader {
    #[prost(uint64, optional, tag = "11")]
    pub fee: Option<u64>,
    #[prost(message, optional, tag = "14")]
    pub fee_payer_pubkey: Option<Pubkey>,
    #[prost(message, optional, tag = "15")]
    pub program_pubkey: Option<Pubkey>,
    #[prost(uint32, tag = "16")]
    pub chain_id: u32,
}
#[derive(Clone, PartialEq, Message)]
pub struct TransactionExecutionResult {
    #[prost(uint64, tag = "4")]
    pub user_error_code: u64,
    #[prost(int32, tag = "5")]
    pub vm_error: i32,
    #[prost(uint64, tag = "6")]
    pub execution_result: u64,
}
#[derive(Clone, PartialEq, Message)]
pub struct Transaction {
    #[prost(message, optional, tag = "1")]
    pub signature: Option<Signature>,
    #[prost(message, optional, tag = "2")]
    pub header: Option<TransactionHeader>,
    #[prost(message, optional, tag = "4")]
    pub execution_result: Option<TransactionExecutionResult>,
    #[prost(uint64, optional, tag = "5")]
    pub slot: Option<u64>,
    #[prost(uint32, optional, tag = "6")]
    pub block_offset: Option<u32>,
}
#[derive(Clone, PartialEq, Message)]
pub struct TransactionRequest {
    #[prost(message, optional, tag = "1")]
    pub signature: Option<Signature>,
    #[prost(int32, tag = "2")]
    pub view: i32,
    #[prost(int32, tag = "4")]
    pub min_consensus: i32,
}
