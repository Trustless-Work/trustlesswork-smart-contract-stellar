use soroban_sdk::{contracttype, Address, BytesN, String, Vec};

#[contracttype]
#[derive(Clone)]
pub struct MilestoneStatusEntry {
    pub index: u32,
    pub status: String,
    /// SHA-256 of the evidence, or `None` if the update left it untouched.
    pub evidence_hash: Option<BytesN<32>>,
}

/// Which mutable escrow properties an `update_escrow` call changed.
/// `platform_fee` also carries before/after values for accounting.
/// `admin`/`platform` are absent: the contract forbids changing them.
#[contracttype]
#[derive(Clone)]
pub struct EscrowPropertyChanges {
    pub engagement_id: bool,
    pub title: bool,
    pub description: bool,
    pub platform_fee: bool,
    pub roles: bool,
    pub trustline: bool,
    pub receiver_memo: bool,
    pub old_platform_fee: u32,
    pub new_platform_fee: u32,
}

/// A milestone appended by `manage_milestones`, at its final index.
#[contracttype]
#[derive(Clone)]
pub struct MilestoneAddedEntry {
    pub index: u32,
    pub amount: i128,
    pub description_hash: BytesN<32>,
}

/// An in-place milestone edit by `manage_milestones`. Each field is `Some`
/// only when that property changed.
#[contracttype]
#[derive(Clone)]
pub struct MilestoneUpdatedEntry {
    pub index: u32,
    pub new_amount: Option<i128>,
    pub new_description_hash: Option<BytesN<32>>,
}

#[contracttype]
#[derive(Clone)]
pub struct DistributionEntry {
    pub address: Address,
    pub amount: i128,
}

#[contracttype]
#[derive(Clone)]
pub struct MilestonePayout {
    pub index: u32,
    pub receiver: Address,
    pub amount: i128,
    pub platform_fee: i128,
    pub trustless_work_fee: i128,
    pub net_amount: i128,
}

#[contracttype]
#[derive(Clone, PartialEq, Eq)]
pub struct Escrow {
    pub engagement_id: String,
    pub title: String,
    pub roles: Roles,
    pub description: String,
    pub platform_fee: u32,
    pub milestones: Vec<Milestone>,
    pub trustline: Trustline,
    pub receiver_memo: u32,
}

/// Per-milestone cross-chain payout target, set by that milestone's receiver.
///
/// `max_fee` is the CCTP Forwarding Service ceiling (Stellar 7-decimal
/// stroops) that milestone's receiver approves for the burn — sized by the
/// API from a live Circle fee quote at the time this is set, not a value
/// the API's caller supplies. Living here (not as a `release_funds`
/// argument) keeps the release signer unable to influence it: only the
/// receiver's own signature on this call authorizes it.
#[contracttype]
#[derive(Clone, PartialEq, Eq)]
pub struct CrossChainDestination {
    pub destination_domain: u32,
    pub mint_recipient: BytesN<32>,
    pub max_fee: i128,
}

/// A dispute or withdraw payout the dispute resolver sends to another chain
/// through CCTP. Only an argument: it is never stored, and it needs no
/// Stellar address — what CCTP can't carry (the 7th decimal) goes to the
/// platform.
#[contracttype]
#[derive(Clone, PartialEq, Eq)]
pub struct CrossChainPayout {
    pub amount: i128,
    pub destination_domain: u32,
    pub mint_recipient: BytesN<32>,
    pub max_fee: i128,
}

#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MilestoneApprovals {
    pub target: u32,
    pub approval_count: u32,
    pub approved_by: Vec<Address>,
}

#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Milestone {
    pub description: String,
    pub status: String,
    pub evidence: String,
    pub approvals: MilestoneApprovals,
    pub amount: i128,
    pub dispute: Dispute,
    pub released: bool,
    pub receiver: Address,
}

#[contracttype]
#[derive(Clone)]
pub struct MilestoneStatusUpdate {
    pub milestone_index: u32,
    pub new_status: String,
    pub new_evidence: Option<String>,
}

#[contracttype]
#[derive(Clone)]
pub struct MilestoneUpdate {
    pub index: u32,
    pub new_description: Option<String>,
    pub new_amount: Option<i128>,
}

#[contracttype]
#[derive(Clone, PartialEq, Eq)]
pub struct Roles {
    pub approvers: Vec<Address>,
    pub service_providers: Vec<Address>,
    pub platform: Address,
    pub release_signers: Vec<Address>,
    pub dispute_resolvers: Vec<Address>,
    pub admin: Address,
    pub observers: Vec<Address>,
}

#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dispute {
    pub is_disputed: bool,
    pub reason: String,
    pub resolved: bool,
}

#[contracttype]
#[derive(Clone, PartialEq, Eq)]
pub struct Trustline {
    pub address: Address,
}

#[contracttype]
#[derive(Clone)]
pub struct AddressBalance {
    pub address: Address,
    pub balance: i128,
    pub trustline_decimals: u32,
}

#[derive(Clone)]
#[contracttype]
pub enum DataKey {
    Escrow,
    Admin,
    FundedAmount,
    Reentrancy,
    ApprovedWasmHash,
    CrossChainDestination(u32),
}
