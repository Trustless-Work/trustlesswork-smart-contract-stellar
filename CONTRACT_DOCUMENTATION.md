# Trustless Work — Multi-Release Escrow Contract Documentation

> **Branch:** `multi-release-develop-v2-cctp`  
> **SDK:** Soroban SDK `30.0.0` / Stellar Soroban (Rust, `#![no_std]`)  
> **Build target:** `wasm32v1-none --release`  
> **Contract name:** `EscrowContract`

---

## Table of Contents

1. [Overview](#1-overview)
2. [Architecture & File Structure](#2-architecture--file-structure)
3. [Data Types (Storage)](#3-data-types-storage)
4. [Roles System](#4-roles-system)
5. [Contract Entry Points (Public Functions)](#5-contract-entry-points-public-functions)
   - 5.1 [Constructor](#51-constructor)
   - 5.2 [tw_new_multi_release_escrow](#52-tw_new_multi_release_escrow)
   - 5.3 [initialize_escrow](#53-initialize_escrow)
   - 5.4 [fund_escrow](#54-fund_escrow)
   - 5.5 [release_funds](#55-release_funds)
   - 5.6 [update_escrow](#56-update_escrow)
   - 5.7 [manage_milestones](#57-manage_milestones)
   - 5.8 [change_milestone_status](#58-change_milestone_status)
   - 5.9 [approve_milestones](#59-approve_milestones)
   - 5.10 [approve_and_release_milestones](#510-approve_and_release_milestones)
   - 5.11 [dispute_milestones](#511-dispute_milestones)
   - 5.12 [resolve_dispute](#512-resolve_dispute)
   - 5.13 [withdraw_remaining_funds](#513-withdraw_remaining_funds)
   - 5.14 [get_escrow](#514-get_escrow)
   - 5.15 [get_escrow_by_contract_id](#515-get_escrow_by_contract_id)
   - 5.16 [get_multiple_escrow_balances](#516-get_multiple_escrow_balances)
   - 5.17 [extend_contract_ttl](#517-extend_contract_ttl)
6. [Core Managers](#6-core-managers)
   - 6.1 [EscrowManager](#61-escrowmanager)
   - 6.2 [MilestoneManager](#62-milestonemanager)
   - 6.3 [DisputeManager](#63-disputemanager)
7. [Fee System](#7-fee-system)
8. [Validation Rules](#8-validation-rules)
9. [Events](#9-events)
10. [Error Codes](#10-error-codes)
11. [Storage Layout](#11-storage-layout)
12. [Lifecycle Flow](#12-lifecycle-flow)
13. [Security Properties](#13-security-properties)
14. [Differences vs Single-Release](#14-differences-vs-single-release)
15. [Cross-Chain Payouts (CCTP)](#15-cross-chain-payouts-cctp)
   - 15.1 [Constants](#151-constants)
   - 15.2 [Data types](#152-data-types)
   - 15.3 [Registering a destination](#153-registering-a-destination)
   - 15.4 [Release routing](#154-release-routing)
   - 15.5 [Dispute and withdraw payouts](#155-dispute-and-withdraw-payouts)
   - 15.6 [When a destination is cleared](#156-when-a-destination-is-cleared)
   - 15.7 [Errors](#157-errors)
   - 15.8 [Events](#158-events)
   - 15.9 [Security properties](#159-security-properties)

---

## 1. Overview

This is a **multi-release escrow** smart contract deployed on the **Stellar Soroban** blockchain. It holds stablecoins (e.g. USDC) on behalf of parties and releases them **per-milestone**. Each milestone has its own:

- **amount** (funds allocated to that milestone)
- **receiver** (who gets paid when this milestone is released)
- **approval tracking** (multi-approver threshold model)
- **dispute state** (can be disputed/resolved independently)

The contract is designed as a **factory + instance** pattern: a parent (factory) contract deploys child escrow contracts via `tw_new_multi_release_escrow`. Each deployed child contract holds exactly one escrow.

**Key capability:** Multiple milestones can be funded under one escrow, and each can be approved, disputed, and released independently.

**Cross-chain payouts (CCTP):** on these `*-v2-cctp` branches the contract can also pay USDC on another chain through Circle's CCTP. The receiver can register a destination for its release payout, and the dispute resolver can send dispute or withdraw entries cross-chain. See [Section 15](#15-cross-chain-payouts-cctp).

---

## 2. Architecture & File Structure

```
contracts/escrow/
├── Cargo.toml                       # Package: soroban-sdk 30.0.0
└── src/
    ├── lib.rs                       # Module tree root, no_std
    ├── contract.rs                  # EscrowContract — all public entry points
    ├── error.rs                     # EscrowError, ReleaseError, CctpError, MilestoneError enums
    ├── storage/
    │   └── types.rs                 # All #[contracttype] structs and DataKey enum
    ├── core/
    │   ├── escrow.rs                # EscrowManager — fund, release, update, query
    │   ├── milestone.rs             # MilestoneManager — status change, approvals
    │   ├── dispute.rs               # DisputeManager — dispute, resolve, withdraw
    │   └── validators/
    │       ├── escrow.rs            # Escrow init/fund/release/update validators
    │       ├── milestone.rs         # Milestone status-change/approval validators
    │       └── dispute.rs           # Dispute/resolve/withdraw validators
    ├── events/
    │   └── handler.rs               # All #[contractevent] structs
    └── modules/
        ├── cctp/
        │   ├── client.rs            # TokenMessengerMinterClient — Circle's CCTP contract interface
        │   ├── constants.rs         # TokenMessengerMinter address, domains, forwarding hook
        │   ├── decimal.rs           # 7 → 6 decimal truncation and remainder
        │   └── release.rs           # Destination validation and the burn with forwarding
        ├── fee/
        │   ├── calculator.rs        # FeeCalculator — basis-point fee math
        │   └── distribution.rs      # calculate_and_distribute_fees
        └── math/
            ├── basic.rs             # BasicMath — safe_add, safe_sub, safe_mul, safe_div
            └── safe.rs              # SafeMath::safe_mul_div (bps) + mul_div_wide (U256)
```

---

## 3. Data Types (Storage)

All types are decorated with `#[contracttype]` which makes them ABI-serializable on Soroban.

### `Escrow`
The root storage struct, stored under `DataKey::Escrow`.

```rust
pub struct Escrow {
    pub engagement_id: String,    // Unique ID (max 100 chars)
    pub title: String,            // Human-readable title (max 100 chars)
    pub roles: Roles,             // All role assignments
    pub description: String,      // Description (max 500 chars)
    pub platform_fee: u32,        // Platform fee in basis points (e.g. 300 = 3%)
    pub milestones: Vec<Milestone>, // Ordered list of milestones (max 50)
    pub trustline: Trustline,     // The token contract address
    pub receiver_memo: u32,       // Optional memo for receiver identification
}
```

### `Milestone`
Each milestone is independently releasable.

```rust
pub struct Milestone {
    pub description: String,       // What work this milestone covers (max 500 chars)
    pub status: String,            // Free-text status string (max 50 chars)
    pub evidence: String,          // URL or text proof of completion (max 500 chars)
    pub approvals: MilestoneApprovals, // Threshold approval tracking
    pub amount: i128,              // Token amount allocated (must be > 0)
    pub dispute: Dispute,          // Dispute state for this milestone
    pub released: bool,            // True once funds for this milestone have been sent
    pub receiver: Address,         // Who receives payment for this milestone
}
```

### `MilestoneApprovals`
Threshold-based approval system per milestone.

```rust
pub struct MilestoneApprovals {
    pub target: u32,              // Number of approvals required (must be > 0, <= approvers.len())
    pub approval_count: u32,      // Current count of unique approvals received
    pub approved_by: Vec<Address>, // List of approvers who have already voted
}
```

A milestone is considered **approved** when `approval_count >= target`.

### `Dispute`
Per-milestone dispute state.

```rust
pub struct Dispute {
    pub is_disputed: bool,  // True while dispute is open and unresolved
    pub reason: String,     // Reason text provided when dispute was opened (max 500 chars)
    pub resolved: bool,     // True once dispute has been resolved (terminal state)
}
```

### `Roles`
All actor addresses for the escrow.

```rust
pub struct Roles {
    pub approvers: Vec<Address>,         // Can approve milestones (max 5)
    pub service_providers: Vec<Address>, // Can change milestone status (max 5)
    pub platform: Address,               // Receives platform fee
    pub release_signers: Vec<Address>,   // Can trigger fund release (max 5)
    pub dispute_resolvers: Vec<Address>, // Can open resolution / resolve disputes (max 5)
    pub admin: Address,                  // Can update escrow properties and manage milestones
    pub observers: Vec<Address>,         // Read-only observers (max 5)
}
```

> **Note:** `receiver` is NOT in `Roles` for multi-release. Each `Milestone` carries its own `receiver`.

### `Trustline`
```rust
pub struct Trustline {
    pub address: Address, // The Stellar asset contract (e.g. USDC SEP-41 token)
}
```

### `MilestoneStatusUpdate`
Used as input for batch status changes.

```rust
pub struct MilestoneStatusUpdate {
    pub milestone_index: u32,
    pub new_status: String,
    pub new_evidence: Option<String>,
}
```

### `MilestoneUpdate`
Used as input for `manage_milestones` to modify existing milestones.

```rust
pub struct MilestoneUpdate {
    pub index: u32,
    pub new_description: Option<String>,
    pub new_amount: Option<i128>,
}
```

> Milestone amount can only be changed when the contract has zero balance (`FundedAmount == 0`).

### `MilestonePayout`
Returned in events to describe each milestone's payment breakdown.

```rust
pub struct MilestonePayout {
    pub index: u32,
    pub receiver: Address,
    pub amount: i128,          // Gross milestone amount
    pub platform_fee: i128,
    pub trustless_work_fee: i128,
    pub net_amount: i128,      // Amount the receiver actually receives
}
```

### `AddressBalance`
Result struct for `get_multiple_escrow_balances`.

```rust
pub struct AddressBalance {
    pub address: Address,
    pub balance: i128,
    pub trustline_decimals: u32,
}
```

### `DataKey`
Soroban persistent storage keys.

```rust
pub enum DataKey {
    Escrow,           // The Escrow struct
    Admin,            // Temporary admin address used during initialization
    FundedAmount,     // Running total of tokens transferred in (i128)
    Reentrancy,       // Reentrancy guard flag (bool)
    ApprovedWasmHash, // Approved WASM hash for child deployment
    CrossChainDestination(u32), // A milestone's CCTP payout destination (Section 15)
}
```

---

## 4. Roles System

| Role | Who they are | What they can do |
|------|-------------|-----------------|
| `admin` | Contract deployer / platform backend | `initialize_escrow`, `update_escrow`, `manage_milestones`, `extend_contract_ttl` |
| `approvers` | Client(s) or designated reviewers | `approve_milestones`, `approve_and_release_milestones`, `dispute_milestones` |
| `service_providers` | Freelancer/contractor side | `change_milestone_status`, `dispute_milestones` |
| `release_signers` | Platform or designated signer | `release_funds`, `approve_and_release_milestones` |
| `dispute_resolvers` | Neutral arbitrator | `resolve_dispute`, `withdraw_remaining_funds` |
| `platform` | Fee receiver address | Receives `platform_fee` on every release |
| `observers` | Auditors/watchers | No on-chain write access; for off-chain indexing |
| `milestone.receiver` | Payee per milestone | Receives `net_amount` when milestone is released; can `dispute_milestones` |

**Role constraints enforced at initialization:**
- `admin` cannot overlap with `approvers`, `service_providers`, `release_signers`, `dispute_resolvers`, or any `milestone.receiver` (`AdminAddressOverlapsWithOtherRole`)
- `dispute_resolvers` cannot overlap with `approvers`, `service_providers`, `release_signers`, `platform`, or any `milestone.receiver` (`DisputeResolverOverlapsWithOtherRole`)
- No duplicate addresses within any role list
- Each role list is capped at **5 members** maximum
- `admin` and `platform` addresses **cannot be changed** after initialization (immutable)

---

## 5. Contract Entry Points (Public Functions)

### 5.1 Constructor
```rust
pub fn __constructor(e: Env, admin: Address, approved_wasm_hash: BytesN<32>)
```
Called once at contract deployment. Stores `admin` and `approved_wasm_hash` in persistent storage with TTL extended to 1 year (31,536,000 ledgers). Both are removed from storage after `initialize_escrow` is called, making the contract permanently settled.

### 5.2 `tw_new_multi_release_escrow`
```rust
pub fn tw_new_multi_release_escrow(
    env: Env,
    signer: Address,
    wasm_hash: BytesN<32>,
    salt: BytesN<32>,
    init_fn: Symbol,
    init_args: Vec<Val>,
    constructor_args: Vec<Val>,
) -> Result<(Address, Val), EscrowError>
```
**Factory deployment function.** Deploys a new child escrow contract and calls its init function in one transaction.

- Fails if the calling contract already has an escrow initialized (`EscrowAlreadyInitialized`)
- Validates `wasm_hash` matches the stored `approved_wasm_hash` (prevents deploying unapproved code)
- Requires `signer.require_auth()`
- Deploys via `env.deployer().with_address(deployer, salt).deploy_v2(wasm_hash, constructor_args)`
- Returns `(deployed_address, init_return_value)`

### 5.3 `initialize_escrow`
```rust
pub fn initialize_escrow(e: &Env, escrow_properties: Escrow) -> Result<Escrow, EscrowError>
```
Sets up the escrow with all its configuration. Can only be called once.

- Requires `stored_admin.require_auth()` (the address stored in `DataKey::Admin`)
- After success, **removes** `DataKey::Admin` and `DataKey::ApprovedWasmHash` from storage permanently
- Extends TTL of `DataKey::Escrow` to 1 year
- Emits `InitEsc` event with `engagement_id`, `milestone_count`, `total_amount`

**Validation:** Full escrow validation (see [Section 8](#8-validation-rules)).

### 5.4 `fund_escrow`
```rust
pub fn fund_escrow(
    e: &Env,
    signer: Address,
    expected_escrow: Escrow,
    amount: i128,
) -> Result<(), EscrowError>
```
Transfers tokens from `signer` into the contract. The `expected_escrow` parameter is a **security check** — the caller must pass the exact current escrow state to prevent race conditions.

- Validates `amount > 0`
- Validates `stored_escrow == expected_escrow` (mismatch → `EscrowPropertiesMismatch`)
- Validates `signer` token balance ≥ `amount`
- Calls `token_client.transfer(signer, contract, amount)`
- Increments `DataKey::FundedAmount`
- Emits `FundEsc` event with `engagement_id`, `funder`, `amount`, `funded_total`

### 5.5 `release_funds`
```rust
pub fn release_funds(
    e: &Env,
    release_signer: Address,
    trustless_work_address: Address,
    milestone_indices: Vec<u32>,
) -> Result<(), ReleaseError>
```
Releases funds for specific milestones. Each milestone in `milestone_indices` must be individually approved and undisputed.

- Only callable by a `release_signer`
- Each milestone must: be approved (`approval_count >= target`), not be disputed, not already released, not already dispute-resolved
- No duplicate indices allowed
- Marks milestones as `released = true` **before** transferring tokens (effects-before-interactions pattern)
- For each milestone: transfers `trustless_work_fee` → `trustless_work_address`, `platform_fee` → `platform`, `net_amount` → `milestone.receiver`; a milestone whose receiver registered a destination is burned through CCTP instead ([15.4](#154-release-routing))
- Emits `ReleaseEsc` event with full `payouts: Vec<MilestonePayout>`

### 5.6 `update_escrow`
```rust
pub fn update_escrow(
    e: &Env,
    admin_address: Address,
    escrow_properties: Escrow,
) -> Result<Escrow, EscrowError>
```
Allows the `admin` to update escrow metadata and role assignments (but not milestones — use `manage_milestones` for that).

- Only callable by current `escrow.roles.admin`
- **Cannot change** `admin` address or `platform` address
- If contract has funds (balance > 0): cannot change `engagement_id`, `title`, `description`, `roles`, `platform_fee`, `trustline`, or `receiver_memo`
- Cannot be called if any milestone is currently disputed
- Preserves existing milestones (new `escrow_properties.milestones` field is ignored)
- Clears every milestone's CCTP destination when `trustline` changes ([15.6](#156-when-a-destination-is-cleared))
- Emits `EscrowUpdated` event

### 5.7 `manage_milestones`
```rust
pub fn manage_milestones(
    e: &Env,
    admin_address: Address,
    new_milestones: Vec<Milestone>,
    milestone_updates: Vec<MilestoneUpdate>,
) -> Result<Escrow, EscrowError>
```
Adds new milestones or updates descriptions/amounts of existing milestones.

- Only callable by `admin`
- Cannot call with both lists empty
- Cannot change milestone `amount` if contract has funds (`FundedAmount > 0`)
- `new_amount` must be > 0 (`AmountCannotBeZero`)
- New milestones: must have `amount > 0`, `approvals.target > 0`, all flags clear, `target <= approvers.len()`
- New milestones: `receiver` cannot be the `admin` (`AdminAddressOverlapsWithOtherRole`) or any `dispute_resolver` (`DisputeResolverOverlapsWithOtherRole`)
- String limits enforced on inputs: new-milestone `description`/`evidence` ≤ 500 chars, `status` ≤ 50 chars, and `new_description` ≤ 500 chars (`StringTooLong`)
- Total milestone count cannot exceed 50
- Changing a milestone's `amount` clears that milestone's CCTP destination ([15.6](#156-when-a-destination-is-cleared))
- Cannot be called if any milestone is disputed, already released, or dispute-resolved
- Emits `MilestonesManaged` event with counts plus the added/updated milestone details

### 5.8 `change_milestone_status`
```rust
pub fn change_milestone_status(
    e: Env,
    updates: Vec<MilestoneStatusUpdate>,
    service_provider: Address,
) -> Result<(), MilestoneError>
```
Allows service providers to update the status and evidence of milestones in a batch.

- Only callable by a `service_provider`
- Rejected for milestones that are terminal: `released` → `MilestoneAlreadyReleased` (16), dispute `resolved` → `MilestoneAlreadyResolved` (17). Updates stay allowed while a milestone's dispute is **open** — fresh evidence can help resolve it
- Batch size: 1–50 updates
- Status string: 1–50 chars; evidence string: 0–500 chars
- Milestone index must be valid
- Emits `MilestoneStatusChanged` event

### 5.9 `approve_milestones`
```rust
pub fn approve_milestones(
    e: Env,
    milestone_indices: Vec<u32>,
    approver: Address,
) -> Result<(), MilestoneError>
```
Records an approver's vote for a set of milestones.

- Only callable by an address in `approvers`
- Each approver can only vote once per milestone (`ApproverAlreadyApprovedMilestone`)
- Cannot approve a milestone that has already reached its approval threshold
- Batch size: 1–50, no duplicates
- Appends `approver` to `milestone.approvals.approved_by` and increments `approval_count`
- Emits `MilestonesApproved` event

### 5.10 `approve_and_release_milestones`
```rust
pub fn approve_and_release_milestones(
    e: Env,
    signer: Address,
    trustless_work_address: Address,
    milestone_indices: Vec<u32>,
) -> Result<(), EscrowError>
```
Atomic combination: approve + release in one transaction. Convenience function for the common case where the same person is both approver and release signer.

- `signer` must be in BOTH `approvers` AND `release_signers` (`SignerMustBeApproverAndReleaseSigner`)
- Internally calls `approve_milestones_inner` then `release_funds_inner` (skips double `require_auth`)
- Emits both `MilestonesApproved` and `ReleaseEsc` events
- Pays the receiver's share like `release_funds`, CCTP included ([15.4](#154-release-routing))

### 5.11 `dispute_milestones`
```rust
pub fn dispute_milestones(
    e: Env,
    signer: Address,
    milestone_indices: Vec<u32>,
    reason: String,
) -> Result<(), EscrowError>
```
Opens a dispute on specific milestones.

- Authorized callers: `approvers`, `service_providers`, `platform`, `release_signers` (global roles, any milestone), or a milestone `receiver`
- A receiver without a global role may only dispute milestones **they are the receiver of** — every index in the batch must belong to them, so mixed batches including another receiver's milestone are rejected (`UnauthorizedToChangeDisputeFlag`)
- `dispute_resolvers` are **explicitly blocked** from opening disputes
- Each targeted milestone must not already be disputed, resolved, or released
- Reason string: max 500 chars
- Sets `milestone.dispute.is_disputed = true` and stores `reason`
- Emits `MilestonesDisputed` event

### 5.12 `resolve_dispute`
```rust
pub fn resolve_dispute(
    e: Env,
    dispute_resolver: Address,
    trustless_work_address: Address,
    milestone_indices: Vec<u32>,
    distributions: Map<Address, i128>,
) -> Result<(), EscrowError>
```
Resolves a dispute for specific milestones by distributing funds proportionally.

- Only callable by a `dispute_resolver`
- Protected by a reentrancy guard (`DataKey::Reentrancy`; re-entry fails with `Reentrancy`)
- Each milestone in `milestone_indices` must have `is_disputed == true` and `resolved == false`; duplicate indices are rejected (`InvalidMilestoneIndex`)
- `distributions` sum must **exactly equal** the total amount of the specified milestones — partial settlement is rejected (`DistributionsMustEqualEscrowBalance`)
- Each amount in distributions must be > 0; max 50 entries
- Sets `dispute.resolved = true`, `dispute.is_disputed = false` for each resolved milestone
- Fees are calculated on the total and distributed proportionally among recipients (see [Section 7](#7-fee-system))
- Rounding remainder assigned to last recipient
- Emits `DisputeResolved` event
- `resolve_dispute_cross_chain` is the same call with cross-chain payouts ([15.5](#155-dispute-and-withdraw-payouts)); `resolve_dispute` runs it with none

### 5.13 `withdraw_remaining_funds`
```rust
pub fn withdraw_remaining_funds(
    e: Env,
    dispute_resolver: Address,
    trustless_work_address: Address,
    distributions: Map<Address, i128>,
) -> Result<(), EscrowError>
```
Used when **all milestones** have been processed (released or dispute-resolved) and there are leftover funds in the contract.

- Protected by reentrancy guard (`DataKey::Reentrancy`; re-entry fails with `Reentrancy`)
- Requires all milestones to be either `released` or `dispute.resolved`
- Requires at least one milestone to have been disputed/resolved, **or** every milestone to be released — a fully-released escrow lets the resolver sweep surplus funds without any dispute
- `distributions` sum must **exactly equal** the contract token balance (`DistributionsMustEqualEscrowBalance`)
- Emits `FundsWithdrawn` event
- `withdraw_remaining_cross_chain` is the same call with cross-chain payouts ([15.5](#155-dispute-and-withdraw-payouts)); `withdraw_remaining_funds` runs it with none

### 5.14 `get_escrow`
```rust
pub fn get_escrow(e: &Env) -> Result<Escrow, EscrowError>
```
Read-only. Returns the stored `Escrow` struct.

### 5.15 `get_escrow_by_contract_id`
```rust
pub fn get_escrow_by_contract_id(e: &Env, contract_id: Address) -> Result<Escrow, EscrowError>
```
Cross-contract read. Calls `get_escrow` on another contract and returns its `Escrow`.

### 5.16 `get_multiple_escrow_balances`
```rust
pub fn get_multiple_escrow_balances(
    e: &Env,
    addresses: Vec<Address>,
) -> Result<Vec<AddressBalance>, EscrowError>
```
Batch balance query. For each address, retrieves the token balance held by that contract.

- Maximum 20 addresses per call
- Reads each contract's escrow to determine its trustline, then queries token balance

### 5.17 `extend_contract_ttl`
```rust
pub fn extend_contract_ttl(
    e: &Env,
    admin: Address,
    ledgers_to_extend: u32,
) -> Result<(), EscrowError>
```
Extends the TTL of the contract's storage to prevent entries from expiring on-chain.

- Only callable by `escrow.roles.admin`
- Uses minimum threshold of 17,280 ledgers (~1 day)
- Extends `DataKey::Escrow` (persistent)
- Extends `DataKey::FundedAmount` (persistent) **when the key exists** — it is otherwise only extended by `fund_escrow`, so it could archive before `Escrow` and block the admin paths that read it (`update_escrow`, `manage_milestones`) until restored
- Extends each milestone's `DataKey::CrossChainDestination(index)` (persistent) that exists
- Extends instance storage
- Emits `TtlExtended` event

---

## 6. Core Managers

### 6.1 EscrowManager

Located in `src/core/escrow.rs`. Handles all escrow lifecycle operations.

**Key internal functions:**

- `get_receiver(milestone)` → `Address` — extracts receiver from milestone (not from roles)
- `release_funds_execute(e, trustless_work_address, milestone_indices, escrow)` — internal implementation shared by `release_funds` and `approve_and_release_milestones`; follows effects-before-interactions (marks released before token transfers)
- `get_escrow(e)` → reads from `DataKey::Escrow`
- `get_escrow_by_contract_id(e, contract_id)` → cross-contract invoke

### 6.2 MilestoneManager

Located in `src/core/milestone.rs`.

- `approve_milestones(e, indices, approver)` — calls `require_auth` then delegates to `approve_milestones_inner`
- `approve_milestones_inner(e, indices, approver)` — skips `require_auth` (used by `approve_and_release_milestones` which already authed)

### 6.3 DisputeManager

Located in `src/core/dispute.rs`.

- `dispute_milestones` — validates authorization, sets `is_disputed = true`
- `resolve_dispute` — validates disputed state, marks resolved, calls `calculate_and_distribute_fees`
- `withdraw_remaining_funds` — reentrancy-guarded, validates all-processed condition

---

## 7. Fee System

**Constants:**
```
TRUSTLESS_WORK_FEE_BPS = 30   // 0.30% to Trustless Work
BASIS_POINTS_DENOMINATOR = 10_000
```

**Formula for each release:**
```
trustless_work_fee = amount * 30 / 10_000
platform_fee = amount * platform_fee_bps / 10_000
receiver_amount = amount - trustless_work_fee - platform_fee
```

`platform_fee` is set by the platform deploying the contract (in basis points, max 9,900 bps = 99%).

**Constraint:** `platform_fee_bps + 30 ≤ 10_000` (total fees cannot exceed 100%).

**For dispute distributions:**

The fee is calculated on the total disputed amount and the net is distributed proportionally among recipients. Rounding dust (from integer division) is added to the last recipient so that `sum(all_transfers) == gross_amount` exactly.

```
distributable = total - trustless_work_fee - platform_fee
net_for_recipient_i = (recipient_amount_i * distributable) / total
remainder → last recipient
```

All arithmetic uses checked operations and returns `EscrowError::Overflow`, `Underflow`, or `DivisionError` on failure. Two helpers avoid intermediate overflow, each suited to a different shape of multiplication:

| Helper | Used by | Technique |
|---|---|---|
| `SafeMath::safe_mul_div(amount, multiplier: u32, divisor)` | Fee calculation (bps) | Splits as `(amount/divisor)*multiplier + ((amount%divisor)*multiplier)/divisor`. Valid because the multiplier is a bps value (≤ 10,000), so each partial product stays in range. |
| `mul_div_wide(e, a, b, divisor)` | Pro-rata dispute distribution | Widens both factors to `U256`, multiplies, divides, then narrows back to `i128`. Required here because `distributable` can be as large as `total`, so the bps split trick would still overflow. |

Both are mathematically identical to `a * b / divisor` with floor rounding; they only differ in how the intermediate product is kept in range. `mul_div_wide` rejects a non-positive divisor (`DivisionError`) and negative operands (`Underflow`).

---

## 8. Validation Rules

### Escrow Initialization
| Rule | Error |
|------|-------|
| `DataKey::Escrow` already exists | `EscrowAlreadyInitialized` |
| `DataKey::Admin` not found | `OnlyAdminAddressExecuteThisFunction` |
| `engagement_id` > 100 chars | `StringTooLong` |
| `title` > 100 chars | `StringTooLong` |
| `description` > 500 chars | `StringTooLong` |
| Milestone `description` > 500 chars | `StringTooLong` |
| Milestone `status` > 50 chars | `StringTooLong` |
| Milestone `evidence` > 500 chars | `StringTooLong` |
| `platform_fee` > 9,900 bps | `PlatformFeeTooHigh` |
| `platform_fee + 30 > 10,000` | `PlatformFeeTooHigh` |
| `approvers` list empty | `ApproversListEmpty` |
| `service_providers` list empty | `ServiceProvidersListEmpty` |
| `release_signers` list empty | `ReleaseSignersListEmpty` |
| `dispute_resolvers` list empty | `DisputeResolversListEmpty` |
| Any role list > 5 members | `RoleLimitExceeded` |
| Duplicate address within a role list | `DuplicateAddressInRole` |
| `dispute_resolver` in `approvers`/`service_providers`/`release_signers`/`platform` | `DisputeResolverOverlapsWithOtherRole` |
| `dispute_resolver` is a `milestone.receiver` | `DisputeResolverOverlapsWithOtherRole` |
| `admin` in any operational role | `AdminAddressOverlapsWithOtherRole` |
| `admin` is a `milestone.receiver` | `AdminAddressOverlapsWithOtherRole` |
| Milestones count > 50 | `TooManyMilestones` |
| Milestone `amount <= 0` | `AmountCannotBeZero` |
| Milestone `approvals.target == 0` | `TargetCannotBeZero` |
| Milestone `target > approvers.len()` | `TargetExceedsApprovers` |
| Milestone has non-zero approval count or flags set | `FlagsMustBeFalse` |

### Release
| Rule | Error |
|------|-------|
| Caller not in `release_signers` | `OnlyReleaseSignerCanReleaseEarnings` |
| `milestone_indices` is empty | `ReleaseMilestonesEmpty` |
| Duplicate index in list | `DuplicateMilestoneIndex` |
| Index out of bounds | `InvalidMilestoneIndex` |
| Milestone `is_disputed == true` | `EscrowOpenedForDisputeResolution` |
| Milestone `dispute.resolved == true` | `EscrowAlreadyResolved` |
| Milestone not approved (`count < target`) | `EscrowNotCompleted` |
| Milestone already released | `MilestoneAlreadyReleased` |
| Contract balance < total release amount | `EscrowBalanceNotEnoughToSendEarnings` |

---

## 9. Events

All events are emitted via the `#[contractevent]` macro with Soroban's structured event system. The first field marked `#[topic]` becomes a filterable topic.

| Event Struct | Topic | Fields |
|---|---|---|
| `InitEsc` | `tw_init`, `engagement_id` | `milestone_count`, `total_amount` |
| `FundEsc` | `tw_fund`, `engagement_id` | `funder`, `amount`, `funded_total` |
| `ReleaseEsc` | `tw_release`, `engagement_id` | `release_signer`, `payouts: Vec<MilestonePayout>` |
| `EscrowUpdated` | `tw_update`, `engagement_id` | `admin`, `changes: EscrowPropertyChanges` |
| `MilestoneStatusChanged` | `tw_ms_change`, `engagement_id` | `service_provider`, `updates: Vec<MilestoneStatusEntry>` |
| `MilestonesApproved` | `tw_ms_approve`, `engagement_id` | `approver`, `milestone_indices` |
| `MilestonesDisputed` | `tw_ms_dispute`, `engagement_id` | `signer`, `reason`, `milestone_indices` |
| `DisputeResolved` | `tw_disp_resolve`, `engagement_id` | `dispute_resolver`, `milestone_indices`, `platform_fee`, `trustless_work_fee`, `distributions` |
| `FundsWithdrawn` | `tw_withdraw`, `engagement_id` | `dispute_resolver`, `platform_fee`, `trustless_work_fee`, `distributions` |
| `MilestonesManaged` | `tw_ms_manage`, `engagement_id` | `admin`, `added_count`, `updated_count`, `added: Vec<MilestoneAddedEntry>`, `updated: Vec<MilestoneUpdatedEntry>` |
| `TtlExtended` | `tw_ttl_extend`, `engagement_id` | `admin`, `ledgers_to_extend` |
| `CrossChainPayoutSent` | `tw_cctp_payout`, `engagement_id` | `amount`, `destination_domain`, `mint_recipient` (one per cross-chain dispute or withdraw payout, [15.8](#158-events)) |

### 9.1 Audit-trail payloads

Events carry **what changed**, not just that something changed, so an
events-only indexer can reconstruct history without diffing storage snapshots
(historical state is archived and may be unavailable).

**`MilestoneStatusEntry`** — one per updated milestone in `MilestoneStatusChanged`:

| Field | Type | Meaning |
|---|---|---|
| `index` | `u32` | Milestone index |
| `status` | `String` | New status |
| `evidence_hash` | `Option<BytesN<32>>` | SHA-256 of the evidence, or `None` if this update left the evidence untouched |

**`EscrowPropertyChanges`** — carried by `EscrowUpdated`:

| Field | Type | Meaning |
|---|---|---|
| `engagement_id`, `title`, `description`, `platform_fee`, `roles`, `trustline`, `receiver_memo` | `bool` | `true` when that property changed |
| `old_platform_fee` / `new_platform_fee` | `u32` | Before/after values (bps) |

`admin` and `platform` are absent: the contract forbids changing them
(`AdminAddressCannotBeChanged`, `PlatformAddressCannotBeChanged`).

**`MilestoneAddedEntry` / `MilestoneUpdatedEntry`** — carried by `MilestonesManaged`:

| Struct | Fields | Meaning |
|---|---|---|
| `MilestoneAddedEntry` | `index: u32`, `amount: i128`, `description_hash: BytesN<32>` | An appended milestone, at its final index |
| `MilestoneUpdatedEntry` | `index: u32`, `new_amount: Option<i128>`, `new_description_hash: Option<BytesN<32>>` | An in-place edit; each field is `Some` only when it changed |

**Why hashes instead of raw text.** Free-text fields (evidence, description) are
capped at 500 bytes; hashing keeps event payloads at a fixed 32 bytes while still
proving *which* content was recorded. To verify a claim, hash the presented text
and compare it to the value in the event — a mismatch proves the content was
altered. Note this is the hash of the field **content**, not the transaction hash.

**Ordering guarantee.** Hashing runs only *after* validation succeeds, so an
over-long string returns `StringTooLong` instead of trapping in the hasher.

---

## 10. Error Codes

### `EscrowError`
| Code | Name | Meaning |
|------|------|---------|
| 1 | `EscrowAlreadyInitialized` | `initialize_escrow` called on an already-initialized contract |
| 2 | `EscrowNotFound` | Storage key `DataKey::Escrow` does not exist |
| 3 | `EscrowAlreadyReleased` | Milestone or escrow already released |
| 4 | `EscrowAlreadyResolved` | Dispute already resolved |
| 5 | `EscrowNotInDispute` | Operation requires dispute to be open |
| 6 | `EscrowOpenedForDisputeResolution` | Cannot release while disputed |
| 7 | `EscrowNotCompleted` | Milestones not fully approved |
| 8 | `EscrowBalanceNotEnoughToSendEarnings` | Contract token balance insufficient |
| 9 | `EscrowPropertiesMismatch` | `expected_escrow` doesn't match stored escrow |
| 10 | `FlagsMustBeFalse` | Milestone has pre-set flags |
| 11 | `AmountCannotBeZero` | Amount ≤ 0 |
| 12 | `PlatformFeeTooHigh` | Fee exceeds 99% cap |
| 13 | `InsufficientFundsForEscrowFunding` | Funder balance < amount |
| 14 | `TooManyEscrowsRequested` | Batch > 20 |
| 15 | `InsufficientFundsForResolution` | Balance < distribution total |
| 16 | `DistributionsMustEqualEscrowBalance` | Distribution total must exactly match the required total (disputed milestones' amounts in `resolve_dispute`, contract balance in `withdraw_remaining_funds`) |
| 17 | `AmountsToBeTransferredShouldBePositive` | Distribution entry ≤ 0 |
| 18 | `TotalAmountCannotBeZero` | Zero total in distribution |
| 19 | `TooManyDistributions` | > 50 distribution entries |
| 20 | `EscrowNotFullyProcessed` | `withdraw_remaining_funds` requires all milestones processed |
| 21 | `Overflow` | Integer overflow |
| 22 | `Underflow` | Integer underflow |
| 23 | `DivisionError` | Division by zero |
| 24 | `OnlyReleaseSignerCanReleaseEarnings` | |
| 25 | `OnlyDisputeResolverCanExecuteThisFunction` | |
| 26 | `UnauthorizedToChangeDisputeFlag` | Caller cannot open a dispute |
| 27 | `DisputeResolverCannotDisputeTheEscrow` | Resolver tried to open dispute |
| 28 | `OnlyAdminAddressExecuteThisFunction` | |
| 29 | `AdminAddressCannotBeChanged` | |
| 30 | `AdminAddressOverlapsWithOtherRole` | |
| 31–34 | Role list empty errors | `ApproversListEmpty` etc. |
| 35 | `NoMilestoneDefined` | |
| 36 | `TooManyMilestones` | > 50 |
| 37 | `TargetCannotBeZero` | |
| 38 | `PlatformAddressCannotBeChanged` | |
| 39 | `ReleaseMilestonesEmpty` | |
| 40 | `MilestoneAlreadyReleased` | |
| 41 | `InvalidMilestoneIndex` | |
| 42 | `BatchMilestoneDisputeEmpty` | |
| 43 | `MilestoneAlreadyDisputed` | |
| 44 | `RoleLimitExceeded` | > 5 per role |
| 45 | `DuplicateAddressInRole` | |
| 46 | `DisputeResolverOverlapsWithOtherRole` | |
| 47 | `MilestoneUpdateNotAllowedWithFunds` | Cannot change amount while funded |
| 48 | `TargetExceedsApprovers` | `target > approvers.len()` |
| 49 | `StringTooLong` | |
| 50 | `SignerMustBeApproverAndReleaseSigner` | For `approve_and_release_milestones` |
| 51 | `Reentrancy` | Reentrancy guard active in `resolve_dispute` / `withdraw_remaining_funds` |
| 52 | `TooManyCrossChainPayouts` | More than 5 cross-chain payouts in one dispute or withdraw call |
| 53 | `CrossChainInvalidDestinationDomain` | A cross-chain payout's domain is not a supported CCTP destination |
| 54 | `CrossChainInvalidRecipient` | A cross-chain payout's `mint_recipient` is all zeros |
| 55 | `CrossChainMaxFeeExceedsCap` | A cross-chain payout's `max_fee` is negative or above 10% of its net amount |
| 56 | `CrossChainUnsupportedBurnToken` | Circle cannot burn the escrow token, so no payout can cross |

### `ReleaseError` (codes 1–14)
Parallel error type used by `release_funds` / `release_funds_inner` specifically. Mapped to `EscrowError` via `From<ReleaseError>`. Code 14 is `BatchTooLarge`: the `milestone_indices` batch exceeds the milestone count (maps to `TooManyMilestones`).

### `CctpError` (codes 1–7)
Returned by `set_cross_chain_destination`, `clear_cross_chain_destination` and `get_cross_chain_destination`. See [15.7](#157-errors).

### `MilestoneError` (codes 1–15)
Used by milestone operations. Mapped to `EscrowError` via `From<MilestoneError>`.

---

## 11. Storage Layout

| Key | Type | TTL | Notes |
|-----|------|-----|-------|
| `DataKey::Admin` | `Address` | 1 year, set at deploy | Removed after `initialize_escrow` |
| `DataKey::ApprovedWasmHash` | `BytesN<32>` | 1 year, set at deploy | Removed after `initialize_escrow` |
| `DataKey::Escrow` | `Escrow` | 1 year, extended on every write | Main escrow state |
| `DataKey::FundedAmount` | `i128` | 1 year, extended on each fund and by `extend_contract_ttl` | Running total of deposited tokens. Never decremented — stays `> 0` after release. |
| `DataKey::Reentrancy` | `bool` | n/a (transient) | Persistent storage used transiently: set on entry to `withdraw_remaining_funds` / `resolve_dispute` and removed before returning, so TTL never applies. Re-entry fails with `FlagsMustBeFalse`. |
| `DataKey::CrossChainDestination(u32)` | `CrossChainDestination` | 1 year, extended on set and by `extend_contract_ttl` | One per milestone index with a registered CCTP destination. Removed by `clear_cross_chain_destination` and by the changes in [15.6](#156-when-a-destination-is-cleared). |

All data keys above use **persistent** storage (survives ledger closings, subject to TTL expiry). No contract data is kept in instance storage, but `extend_contract_ttl` also extends the **instance** TTL to keep the contract instance and its code alive.

TTL extensions always use `threshold = 17,280` (approximately 1 day). The `extend_to` value depends on the caller:

- Internal writes (`initialize_escrow`, `fund_escrow`, releases, disputes, milestone changes) use `extend_to = 31,536,000` (approximately 1 year at ~2s per ledger).
- `extend_contract_ttl` uses the admin-supplied `ledgers_to_extend` argument.

Because the threshold is 17,280, an extension is a no-op while the entry's remaining TTL is still above that value.

---

## 12. Lifecycle Flow

```
DEPLOY (constructor)
  │  stores: Admin, ApprovedWasmHash
  ▼
INITIALIZE (initialize_escrow)
  │  admin.require_auth()
  │  stores: Escrow (with milestones)
  │  removes: Admin, ApprovedWasmHash
  ▼
FUND (fund_escrow) ← can be called multiple times
  │  signer transfers tokens to contract
  │  increments FundedAmount
  ▼
SERVICE PROVIDER WORKS
  │  change_milestone_status → updates status/evidence
  ▼
APPROVALS (approve_milestones)
  │  approvers vote per-milestone
  │  each milestone tracks approved_by + approval_count
  │  milestone is "approved" when approval_count >= target
  ▼
  ┌────────────────────────────────────────────────────┐
  │  HAPPY PATH                DISPUTE PATH            │
  │                                                    │
  │  release_funds             dispute_milestones      │
  │  (or approve_and_release)  sets is_disputed=true   │
  │                                                    │
  │  For each released MS:       resolve_dispute       │
  │  → TW fee → platform fee     sets resolved=true    │
  │  → net_amount → receiver     distributes fees      │
  │                                                    │
  │                            (if leftover funds)     │
  │                            withdraw_remaining_funds│
  └────────────────────────────────────────────────────┘
```

---

## 13. Security Properties

1. **Reentrancy protection** — `withdraw_remaining_funds` uses `DataKey::Reentrancy` flag (set before calls, removed after). Prevents reentrant calls via malicious token contracts.

2. **Effects before interactions** — `release_funds_execute` marks milestones as `released = true` and writes to storage *before* any token transfers.

3. **Expected-escrow check in `fund_escrow`** — The caller must supply the exact current escrow state as `expected_escrow`. If another transaction modified the escrow between the caller's read and this call, `EscrowPropertiesMismatch` is returned. This is a TOCTOU protection.

4. **Role isolation** — `dispute_resolvers` cannot overlap with `approvers`, `service_providers`, `release_signers`, or `platform`. Prevents a resolver from both disputing and resolving, and (via the `platform` check) from deciding a disputed split while also collecting the platform fee.

5. **Admin cannot be operational** — `admin` is blocked from `approvers`, `service_providers`, `release_signers`, and `dispute_resolvers`. Admin is purely a configuration role.

6. **Immutable admin and platform** — Once set at initialization, neither `admin` nor `platform` address can be changed. Prevents privilege escalation post-deployment.

7. **Milestone flags must be clean at init** — All `approved_by`, `approval_count`, `released`, `is_disputed`, `resolved` must be zero/false when the escrow is initialized.

8. **Fee cap** — Total fees (`platform_fee + 0.30%`) cannot exceed 100%. Receiver always gets > 0 when amount > 0.

9. **Overflow-safe math** — All arithmetic goes through checked operations, returning explicit error codes instead of panicking. Multiplication-then-division uses `safe_mul_div` (bps split) or `mul_div_wide` (256-bit intermediate) so the intermediate product cannot overflow `i128` — relevant for high-decimal trustlines.

10. **WASM hash verification** — Factory deployment validates the WASM hash against the approved hash stored at construction time, preventing deployment of unapproved contract code.

---

## 14. Differences vs Single-Release

| Aspect | Multi-Release (`feat/multi-release-v2`) | Single-Release (`feat/single-release-v2`) |
|--------|-----------------------------------------|------------------------------------------|
| Escrow `amount` | Per-milestone (`Milestone.amount`) | Single field on `Escrow.amount` |
| Receiver | Per-milestone (`Milestone.receiver`) | Single `Roles.receiver` |
| Release | Per milestone index(es) | Entire escrow at once |
| Dispute scope | Per milestone | Entire escrow |
| `Dispute` struct location | Inside each `Milestone` | Inside `Escrow` |
| `released` flag location | Inside each `Milestone` | Inside `Escrow` |
| `MilestoneUpdate.new_amount` | Yes (can update amount) | No (amount is on escrow) |
| Deploy function name | `tw_new_multi_release_escrow` | `tw_new_single_release_escrow` |
| `dispute_milestones` signature | Takes `milestone_indices: Vec<u32>` | `dispute_escrow` — no indices |
| `resolve_dispute` signature | Takes `milestone_indices: Vec<u32>` | No indices (resolves whole escrow) |
| `InitEsc` event fields | `milestone_count`, `total_amount` | `amount`, `platform_fee`, `trustline`, `receiver` |
| `ReleaseEsc` event fields | `payouts: Vec<MilestonePayout>` | `receiver`, `amount`, `platform_fee`, `trustless_work_fee`, `net_amount` |
| `EscrowPropertyChanges` fields | No amount fields (amounts are per-milestone) | Includes `amount` flag + `old_amount`/`new_amount` (escrow-level amount) |
| `MilestoneAddedEntry` fields | `index`, `amount`, `description_hash` | `index`, `description_hash` (no per-milestone amount) |
| `MilestoneUpdatedEntry` fields | `index`, `new_amount`, `new_description_hash` | `index`, `new_description_hash` |
| `Roles.receiver` field | Not present | Present |
| Admin overlap check includes receiver | Yes (against every `milestone.receiver`) | Yes (`admin != receiver`) |
| Dispute resolver overlap check includes receiver | Yes (against every `milestone.receiver`) | Yes (`resolver != receiver`) |

---

## 15. Cross-Chain Payouts (CCTP)

The contract can pay USDC on another chain through Circle's Cross-Chain Transfer Protocol (CCTP v2) with Circle's
Forwarding Service. The escrow burns USDC on Stellar through Circle's `TokenMessengerMinter`, and Circle mints it on
the destination chain without any signature or gas on that chain. The escrow itself, its roles, approvals, milestones
and disputes stay on Stellar, and the Trustless Work and platform fees are always paid on Stellar.

Two independent paths use it:

- **Release:** the receiver registers a destination ([15.3](#153-registering-a-destination)), and releases send the
  receiver's net share there ([15.4](#154-release-routing)).
- **Dispute and withdraw:** the dispute resolver passes cross-chain payouts in the call itself
  ([15.5](#155-dispute-and-withdraw-payouts)). The registered destination plays no part there.

### 15.1 Constants

| Constant | Value | Meaning |
|---|---|---|
| `CCTP_TOKEN_MESSENGER_STRKEY` (`modules/cctp/constants.rs`) | `CDNG7HXAPBWICI2E3AUBP3YZWZELJLYSB6F5CC7WLDTLTHVM74SLRTHP` | Circle's `TokenMessengerMinter` on Stellar testnet |
| `VALID_CCTP_DESTINATION_DOMAINS` | `0, 1, 2, 3, 5, 6, 7` | Ethereum, Avalanche, OP Mainnet, Arbitrum, Solana, Base, Polygon PoS |
| `STELLAR_CCTP_DOMAIN` | `27` | Stellar's own domain, always rejected as a destination |
| `CCTP_MIN_FINALITY_THRESHOLD_STANDARD` | `2000` | Standard Transfer |
| `cctp_forward_hook_data` | `cctp-forward` zero-padded to 24 bytes, version `0`, payload length `0` (32 bytes) | Opts the burn into the Forwarding Service |
| `MAX_FEE_CAP_DIVISOR` (`modules/cctp/release.rs`) | `10` | `max_fee` can't exceed 10% of the amount it is checked against |
| `MAX_CROSS_CHAIN_PAYOUTS` (`modules/fee/distribution.rs`) | `5` | Cross-chain payouts per dispute or withdraw call; each one adds an approve and a burn to the transaction |

### 15.2 Data types

```rust
pub struct CrossChainDestination {
    pub destination_domain: u32,
    pub mint_recipient: BytesN<32>,
    pub max_fee: i128,
}

pub struct CrossChainPayout {
    pub amount: i128,
    pub destination_domain: u32,
    pub mint_recipient: BytesN<32>,
    pub max_fee: i128,
}
```

- `CrossChainDestination` is stored (DataKey::CrossChainDestination(milestone_index)) and only that milestone's `receiver` can set it.
- `CrossChainPayout` is an argument of the cross-chain dispute and withdraw calls and is never stored. `amount` is
  gross, like a `distributions` value: fees come out of it.
- `mint_recipient` is the 32-byte CCTP recipient: an EVM address left-padded with zeros, or a Solana USDC token
  account. The contract only checks that it is not all zeros.
- `max_fee` is the Forwarding Service fee ceiling, in the escrow token's units (7 decimals). The API sizes it from a
  live Circle quote; the contract only bounds it (`MAX_FEE_CAP_DIVISOR`).

### 15.3 Registering a destination

```rust
pub fn set_cross_chain_destination(
    e: &Env,
    receiver: Address,
    milestone_index: u32,
    destination_domain: u32,
    mint_recipient: BytesN<32>,
    max_fee: i128,
) -> Result<(), CctpError>

pub fn clear_cross_chain_destination(
    e: &Env,
    receiver: Address,
    milestone_index: u32,
) -> Result<(), CctpError>

pub fn get_cross_chain_destination(
    e: &Env,
    milestone_index: u32,
) -> Result<CrossChainDestination, CctpError>
```

- Only that milestone's `receiver` can set or clear it, with its signature (`OnlyReceiverCanSetDestination` otherwise; `MilestoneNotFound` for an index that does not exist).
- `set_cross_chain_destination` checks, in order:
  - `destination_domain` is in `VALID_CCTP_DESTINATION_DOMAINS` (`InvalidDestinationDomain`);
  - `mint_recipient` is not all zeros (`InvalidRecipient`);
  - `0 <= max_fee <= amount / 10`, where `amount` is the milestone's `amount` (`MaxFeeExceedsCap`);
  - Circle can burn the escrow token: `get_max_burn_amount_per_message(token)` returns a positive limit
    (`UnsupportedBurnToken`). On 2026-11-20 USDC qualified and EURC did not.
- Setting again replaces the previous destination. There is no state check: set and clear work at any time, and the
  destination only matters at the next release.
- `get_cross_chain_destination` returns the stored destination or `DestinationNotSet`.
- None of the three emits an event.

### 15.4 Release routing

In `release_funds` and `approve_and_release_milestones`, for each milestone released, the Trustless Work fee and the platform fee are paid on Stellar first. Then, if
that milestone's `DataKey::CrossChainDestination(index)` exists, the receiver's net amount goes through `release_receiver_amount_via_cctp_forwarding`
instead of a Stellar transfer:

1. `burn_amount` is the net amount truncated to 6 decimals (USDC has 7 on Stellar and 6 in CCTP). The 7th-decimal
   remainder is transferred to the receiver on Stellar, so nothing stays in the contract.
2. The burn's `max_fee` is Circle's protocol fee, read live with `get_min_fee_amount(token, burn_amount)`, plus the
   stored `max_fee`.
3. The contract approves the `TokenMessengerMinter` for `burn_amount` (expires after 100,000 ledgers).
4. It calls `deposit_for_burn_with_hook` with `destination_caller` all zeros (a non-zero value disables forwarding),
   `min_finality_threshold = 2000` and the forwarding hook.
5. Circle attests the burn and its Forwarding Service mints on the destination chain. Circle's fee comes out of the
   minted USDC.

Without a destination the net amount is a normal Stellar transfer, as without CCTP. `ReleaseEsc` is unchanged; a
burn shows up as a token transfer from the escrow to the `TokenMessengerMinter`.

### 15.5 Dispute and withdraw payouts

```rust
pub fn resolve_dispute_cross_chain(
    e: Env,
    dispute_resolver: Address,
    trustless_work_address: Address,
    milestone_indices: Vec<u32>,
    distributions: Map<Address, i128>,
    cross_chain: Vec<CrossChainPayout>,
) -> Result<(), EscrowError>

pub fn withdraw_remaining_cross_chain(
    e: Env,
    dispute_resolver: Address,
    trustless_work_address: Address,
    distributions: Map<Address, i128>,
    cross_chain: Vec<CrossChainPayout>,
) -> Result<(), EscrowError>
```

`resolve_dispute` and `withdraw_remaining_funds` call these with an empty `cross_chain`, so their behavior is
unchanged. With payouts in `cross_chain`:

- The dispute resolver chooses, per entry and at signing time, between a Stellar address in `distributions` and a
  `CrossChainPayout`. A cross-chain payout needs no Stellar address or trustline, and nothing about it is stored.
- Every amount in both lists must be positive (`AmountsToBeTransferredShouldBePositive`). `distributions` keeps its
  50-entry limit, and `cross_chain` can't have more than 5 (`TooManyCrossChainPayouts`).
- The sum of both lists follows the usual rules (`DistributionsMustEqualEscrowBalance`): in `resolve_dispute_cross_chain` it must equal the combined amount of the named milestones, and in `withdraw_remaining_cross_chain` the contract balance.
- Fees are computed on the total of both lists and paid on Stellar. Each entry receives
  `amount × (total − fees) / total`. The rounding remainder goes to the last Stellar entry, or to the last
  cross-chain payout when there is none.
- Each payout is checked on its net amount before any transfer: burnable token (`CrossChainUnsupportedBurnToken`),
  domain (`CrossChainInvalidDestinationDomain`), recipient (`CrossChainInvalidRecipient`) and
  `0 <= max_fee <= net / 10` (`CrossChainMaxFeeExceedsCap`).
- Transfers run in this order: Trustless Work fee to `trustless_work_address`, platform fee, Stellar entries, then each
  cross-chain payout is burned as in [15.4](#154-release-routing), steps 1–5. Here the 7th-decimal remainder goes
  to `roles.platform`, not to a receiver.
- Each cross-chain payout emits `CrossChainPayoutSent`. `DisputeResolved` and `FundsWithdrawn` list only the
  Stellar entries in `distributions`; their fee fields cover both lists.

### 15.6 When a destination is cleared

A registered destination belongs to the receiver that set it, its `max_fee` was checked against the amount at that
time, and its token was checked as burnable. So:

- `update_escrow` removes every milestone's destination when `trustline` changes.
- `manage_milestones` removes a milestone's destination when its `amount` changes.
- `clear_cross_chain_destination` removes one at that milestone receiver's request.
- A release does **not** remove it.

`extend_contract_ttl` extends the destination's TTL along with the other keys.

### 15.7 Errors

`CctpError`, returned by the three destination functions:

| Code | Name | Meaning |
|---|---|---|
| 1 | `InvalidDestinationDomain` | Domain not in `VALID_CCTP_DESTINATION_DOMAINS` |
| 2 | `InvalidRecipient` | `mint_recipient` is all zeros |
| 3 | `OnlyReceiverCanSetDestination` | Caller is not that milestone's `receiver` |
| 4 | `DestinationNotSet` | No destination registered |
| 5 | `MilestoneNotFound` | `milestone_index` does not exist (or the escrow is not initialized) |
| 6 | `MaxFeeExceedsCap` | `max_fee` is negative or above 10% of the milestone's `amount` |
| 7 | `UnsupportedBurnToken` | Circle cannot burn the escrow token |

These codes overlap with `EscrowError` numbers; the function that returned them tells which enum applies. The
cross-chain dispute and withdraw calls return `EscrowError` instead: `From<CctpError>` maps the checks to codes
52–56 ([Section 10](#10-error-codes)). An error raised inside Circle's `TokenMessengerMinter`
surfaces as Circle's own contract error, not as an `EscrowError`.

### 15.8 Events

| Event Struct | Topic | Fields |
|---|---|---|
| `CrossChainPayoutSent` | `tw_cctp_payout`, `engagement_id` | `amount: i128`, `destination_domain: u32`, `mint_recipient: BytesN<32>` |

Emitted once per cross-chain payout of `resolve_dispute_cross_chain` or `withdraw_remaining_cross_chain`. `amount`
is the payout's net amount with 7 decimals, before the 6-decimal truncation. Releases through a registered
destination emit no CCTP-specific event, and setting or clearing a destination emits none.

### 15.9 Security properties

1. **The receiver decides where its release payout goes.** Only the receiver can set or clear the destination; a
   release signer only decides when to release.
2. **The dispute resolver decides cross-chain dispute and withdraw payouts** at signing time, entry by entry.
3. **A wrong `mint_recipient` can't be recovered.** The funds leave Stellar in the burn, and no escrow role can
   reach them on the destination chain.
4. **`max_fee` is bounded on-chain** at 10%, as defense in depth against a bogus value from the API or a direct call.
5. **No intermediary.** The contract calls Circle's `TokenMessengerMinter` itself; there is no Trustless Work wallet
   or relayer in between.
6. **The Stellar side is atomic; the mint is not.** Fees, Stellar transfers and burns succeed or fail together.
   Circle attests and mints later and asynchronously, and the contract does not observe a failed forward.
