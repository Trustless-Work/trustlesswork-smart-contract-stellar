extern crate std;

use crate::error::{CctpError, EscrowError};
use crate::events::handler::CrossChainPayoutSent;
use crate::modules::cctp::constants::{cctp_forward_hook_data, CCTP_TOKEN_MESSENGER_STRKEY};
use crate::modules::cctp::release::{
    release_receiver_amount_via_cctp_forwarding_with_messenger,
};
use crate::storage::types::{
    CrossChainPayout, Dispute, Escrow, Milestone, MilestoneApprovals, MilestoneUpdate, Roles,
    Trustline,
};
use soroban_sdk::testutils::Events;
use soroban_sdk::{
    contract, contractimpl, testutils::Address as _, token, vec, xdr, Address, Bytes, BytesN, Env,
    Event, Map, String, TryFromVal,
};
use token::Client as TokenClient;

use super::helpers::{create_escrow_contract, create_usdc_token};

/// Mock standing in for Circle's TokenMessengerMinter: requires the caller's
/// auth and pulls the approved USDC from the caller via the allowance.
#[contract]
pub struct MockTokenMessenger;

#[contractimpl]
impl MockTokenMessenger {
    /// Pulls the approved USDC and asserts the hook data matches
    /// the reserved `cctp-forward` magic bytes, so a regression that mangles
    /// the encoding fails the test instead of silently burning funds with
    /// a broken forward request.
    #[allow(clippy::too_many_arguments)]
    pub fn deposit_for_burn_with_hook(
        e: Env,
        caller: Address,
        amount: i128,
        _destination_domain: u32,
        _mint_recipient: BytesN<32>,
        burn_token: Address,
        _destination_caller: BytesN<32>,
        _max_fee: i128,
        _min_finality_threshold: u32,
        hook_data: Bytes,
    ) {
        caller.require_auth();
        assert_eq!(hook_data, cctp_forward_hook_data(&e));
        let self_addr = e.current_contract_address();
        TokenClient::new(&e, &burn_token).transfer_from(&self_addr, &caller, &self_addr, &amount);
    }

    /// Marks `token` as burnable, like Circle's per-token burn limit.
    pub fn support_token(e: Env, token: Address) {
        e.storage().instance().set(&token, &1_000_000_000_000_000i128);
    }

    pub fn get_max_burn_amount_per_message(e: Env, local_token: Address) -> Option<i128> {
        e.storage().instance().get(&local_token)
    }

    /// Fixed protocol fee for tests — real value comes from Circle's live
    /// `TokenMessengerMinter` config, irrelevant to what this mock verifies.
    pub fn get_min_fee_amount(_e: Env, _burn_token: Address, _amount: i128) -> i128 {
        0
    }
}

/// Registers the mock at Circle's hardcoded address with `token` burnable.
fn register_messenger(env: &Env, token: &Address) -> Address {
    let messenger = Address::from_str(env, CCTP_TOKEN_MESSENGER_STRKEY);
    env.register_at(&messenger, MockTokenMessenger, ());
    MockTokenMessengerClient::new(env, &messenger).support_token(token);
    messenger
}

fn evm_recipient(e: &Env, byte: u8) -> BytesN<32> {
    let mut bytes = [0u8; 32];
    bytes[31] = byte;
    BytesN::from_array(e, &bytes)
}

fn milestone(env: &Env, amount: i128, receiver: &Address) -> Milestone {
    Milestone {
        description: String::from_str(env, "M"),
        status: String::from_str(env, "Completed"),
        evidence: String::from_str(env, "Done"),
        approvals: MilestoneApprovals {
            target: 1,
            approval_count: 0,
            approved_by: vec![env],
        },
        amount,
        dispute: Dispute {
            is_disputed: false,
            reason: String::from_str(env, ""),
            resolved: false,
        },
        released: false,
        receiver: receiver.clone(),
    }
}

struct EscrowFixture {
    escrow: Escrow,
    admin: Address,
    approver: Address,
    release_signer: Address,
    platform: Address,
    receiver0: Address,
    receiver1: Address,
    dispute_resolver: Address,
}

/// Two milestones with DIFFERENT receivers, to prove per-milestone routing.
fn base_escrow(env: &Env, usdc: &Address, amount_each: i128, platform_fee: u32) -> EscrowFixture {
    let admin = Address::generate(env);
    let approver = Address::generate(env);
    let release_signer = Address::generate(env);
    let platform = Address::generate(env);
    let receiver0 = Address::generate(env);
    let receiver1 = Address::generate(env);
    let dispute_resolver = Address::generate(env);

    let roles = Roles {
        approvers: vec![env, approver.clone()],
        service_providers: vec![env, Address::generate(env)],
        platform: platform.clone(),
        release_signers: vec![env, release_signer.clone()],
        dispute_resolvers: vec![env, dispute_resolver.clone()],
        admin: admin.clone(),
        observers: vec![env],
    };

    let escrow = Escrow {
        engagement_id: String::from_str(env, "cctp_multi"),
        title: String::from_str(env, "CCTP Multi"),
        description: String::from_str(env, "Per-milestone cross-chain"),
        roles,
        platform_fee,
        milestones: vec![
            env,
            milestone(env, amount_each, &receiver0),
            milestone(env, amount_each, &receiver1),
        ],
        trustline: Trustline {
            address: usdc.clone(),
        },
        receiver_memo: 0,
    };

    EscrowFixture {
        escrow,
        admin,
        approver,
        release_signer,
        platform,
        receiver0,
        receiver1,
        dispute_resolver,
    }
}

fn net_of(amount: i128, platform_fee: u32) -> (i128, i128, i128) {
    let tw = amount * 30 / 10_000;
    let plat = amount * platform_fee as i128 / 10_000;
    (tw, plat, amount - tw - plat)
}

#[test]
fn release_routes_milestone_to_cctp_when_its_receiver_registered() {
    let env = Env::default();
    env.mock_all_auths();

    let admin = Address::generate(&env);
    let usdc = create_usdc_token(&env, &admin);

    let messenger = register_messenger(&env, &usdc.0.address);

    let each: i128 = 50_000_000;
    let platform_fee: u32 = 500;
    let f = base_escrow(&env, &usdc.0.address, each, platform_fee);
    let tw_address = Address::generate(&env);

    let client = create_escrow_contract(&env, &f.admin).client;
    client.initialize_escrow(&f.escrow);
    usdc.1.mint(&client.address, &(each * 2));

    // Only milestone 0's receiver registers a cross-chain destination.
    client.set_cross_chain_destination(&f.receiver0, &0u32, &6, &evm_recipient(&env, 0xAB), &200_000i128);

    client.approve_milestones(&vec![&env, 0u32], &f.approver);
    client.approve_milestones(&vec![&env, 1u32], &f.approver);
    client.release_funds(&f.release_signer, &tw_address, &vec![&env, 0u32, 1u32]);

    let (_tw, _plat, net) = net_of(each, platform_fee);

    // Milestone 0 -> burned via the messenger; milestone 1 -> Stellar receiver.
    assert_eq!(usdc.0.balance(&messenger), net);
    assert_eq!(usdc.0.balance(&f.receiver0), 0);
    assert_eq!(usdc.0.balance(&f.receiver1), net);
    assert_eq!(usdc.0.balance(&client.address), 0);
}

#[test]
fn release_stays_on_stellar_without_registered_destination() {
    let env = Env::default();
    env.mock_all_auths();

    let admin = Address::generate(&env);
    let usdc = create_usdc_token(&env, &admin);

    let each: i128 = 50_000_000;
    let platform_fee: u32 = 500;
    let f = base_escrow(&env, &usdc.0.address, each, platform_fee);
    let tw_address = Address::generate(&env);

    let client = create_escrow_contract(&env, &f.admin).client;
    client.initialize_escrow(&f.escrow);
    usdc.1.mint(&client.address, &(each * 2));

    client.approve_milestones(&vec![&env, 0u32], &f.approver);
    client.release_funds(&f.release_signer, &tw_address, &vec![&env, 0u32]);

    let (_tw, _plat, net) = net_of(each, platform_fee);
    assert_eq!(usdc.0.balance(&f.receiver0), net);
}

#[test]
fn only_milestone_receiver_can_set_destination() {
    let env = Env::default();
    env.mock_all_auths();

    let admin = Address::generate(&env);
    let usdc = create_usdc_token(&env, &admin);

    let f = base_escrow(&env, &usdc.0.address, 50_000_000, 500);
    let client = create_escrow_contract(&env, &f.admin).client;
    client.initialize_escrow(&f.escrow);

    // receiver1 tries to set the destination for milestone 0 (not theirs).
    let res = client.try_set_cross_chain_destination(
        &f.receiver1,
        &0u32,
        &6,
        &evm_recipient(&env, 0xAB),
        &200_000i128,
    );
    assert_eq!(
        res,
        Err(Ok(CctpError::OnlyReceiverCanSetDestination))
    );
}

#[test]
fn set_destination_rejects_invalid_milestone_index() {
    let env = Env::default();
    env.mock_all_auths();

    let admin = Address::generate(&env);
    let usdc = create_usdc_token(&env, &admin);

    let f = base_escrow(&env, &usdc.0.address, 50_000_000, 500);
    let client = create_escrow_contract(&env, &f.admin).client;
    client.initialize_escrow(&f.escrow);

    let res = client.try_set_cross_chain_destination(
        &f.receiver0,
        &99u32,
        &6,
        &evm_recipient(&env, 0xAB),
        &200_000i128,
    );
    assert_eq!(res, Err(Ok(CctpError::MilestoneNotFound)));
}

#[test]
fn set_destination_rejects_invalid_domain_and_zero_recipient() {
    let env = Env::default();
    env.mock_all_auths();

    let admin = Address::generate(&env);
    let usdc = create_usdc_token(&env, &admin);

    let f = base_escrow(&env, &usdc.0.address, 50_000_000, 500);
    let client = create_escrow_contract(&env, &f.admin).client;
    client.initialize_escrow(&f.escrow);

    let bad_domain =
        client.try_set_cross_chain_destination(&f.receiver0, &0u32, &999, &evm_recipient(&env, 1), &200_000i128);
    assert_eq!(bad_domain, Err(Ok(CctpError::InvalidDestinationDomain)));

    let zero_recipient = client.try_set_cross_chain_destination(
        &f.receiver0,
        &0u32,
        &6,
        &BytesN::from_array(&env, &[0u8; 32]),
        &200_000i128,
    );
    assert_eq!(zero_recipient, Err(Ok(CctpError::InvalidRecipient)));
}

#[test]
fn set_destination_rejects_max_fee_exceeding_cap() {
    let env = Env::default();
    env.mock_all_auths();

    let admin = Address::generate(&env);
    let usdc = create_usdc_token(&env, &admin);
    register_messenger(&env, &usdc.0.address);

    // milestone amount = 50_000_000 -> cap is amount / 10 = 5_000_000.
    let f = base_escrow(&env, &usdc.0.address, 50_000_000, 500);
    let client = create_escrow_contract(&env, &f.admin).client;
    client.initialize_escrow(&f.escrow);

    let too_high = client.try_set_cross_chain_destination(
        &f.receiver0,
        &0u32,
        &6,
        &evm_recipient(&env, 0xAB),
        &5_000_001i128,
    );
    assert_eq!(too_high, Err(Ok(CctpError::MaxFeeExceedsCap)));

    let negative = client.try_set_cross_chain_destination(
        &f.receiver0,
        &0u32,
        &6,
        &evm_recipient(&env, 0xAB),
        &-1i128,
    );
    assert_eq!(negative, Err(Ok(CctpError::MaxFeeExceedsCap)));

    let at_cap = client.try_set_cross_chain_destination(
        &f.receiver0,
        &0u32,
        &6,
        &evm_recipient(&env, 0xAB),
        &5_000_000i128,
    );
    assert!(at_cap.is_ok());
}

#[test]
fn receiver_can_clear_destination_to_revert_to_stellar() {
    let env = Env::default();
    env.mock_all_auths();

    let admin = Address::generate(&env);
    let usdc = create_usdc_token(&env, &admin);
    register_messenger(&env, &usdc.0.address);

    let each: i128 = 50_000_000;
    let platform_fee: u32 = 500;
    let f = base_escrow(&env, &usdc.0.address, each, platform_fee);
    let tw_address = Address::generate(&env);

    let client = create_escrow_contract(&env, &f.admin).client;
    client.initialize_escrow(&f.escrow);
    usdc.1.mint(&client.address, &(each * 2));

    client.set_cross_chain_destination(&f.receiver0, &0u32, &6, &evm_recipient(&env, 0xAB), &200_000i128);
    client.clear_cross_chain_destination(&f.receiver0, &0u32);

    client.approve_milestones(&vec![&env, 0u32], &f.approver);
    client.release_funds(&f.release_signer, &tw_address, &vec![&env, 0u32]);

    let (_tw, _plat, net) = net_of(each, platform_fee);
    assert_eq!(usdc.0.balance(&f.receiver0), net);
}

/// Security regression: reducing a milestone's amount via `manage_milestones`
/// must clear its registered CrossChainDestination so a `max_fee` validated
/// against the old (larger) amount can't survive as a stale value exceeding the
/// 10% cap of the new (smaller) amount. The payout then reverts to Stellar.
#[test]
fn reducing_milestone_amount_clears_cross_chain_destination() {
    let env = Env::default();
    env.mock_all_auths();

    let admin = Address::generate(&env);
    let usdc = create_usdc_token(&env, &admin);

    let messenger = register_messenger(&env, &usdc.0.address);

    let each: i128 = 50_000_000;
    let platform_fee: u32 = 500;
    let f = base_escrow(&env, &usdc.0.address, each, platform_fee);
    let tw_address = Address::generate(&env);

    let client = create_escrow_contract(&env, &f.admin).client;
    client.initialize_escrow(&f.escrow);

    // Receiver approves a max_fee at the 10% cap of the original amount.
    let original_max_fee = each / 10;
    client.set_cross_chain_destination(
        &f.receiver0,
        &0u32,
        &6,
        &evm_recipient(&env, 0xAB),
        &original_max_fee,
    );
    assert_eq!(
        client.get_cross_chain_destination(&0u32).max_fee,
        original_max_fee
    );

    // Admin reduces milestone 0's amount while the contract is unfunded. The
    // stale max_fee would now be 100% of the new amount, violating the cap.
    let reduced: i128 = each / 10;
    let updates = vec![
        &env,
        MilestoneUpdate {
            index: 0u32,
            new_description: None,
            new_amount: Some(reduced),
        },
    ];
    client.manage_milestones(&f.admin, &vec![&env], &updates);

    // The destination must have been cleared.
    assert_eq!(
        client.try_get_cross_chain_destination(&0u32).err(),
        Some(Ok(CctpError::DestinationNotSet))
    );

    // And at release the milestone 0 payout reverts to the Stellar receiver
    // instead of burning via the messenger.
    usdc.1.mint(&client.address, &reduced);
    client.approve_milestones(&vec![&env, 0u32], &f.approver);
    client.release_funds(&f.release_signer, &tw_address, &vec![&env, 0u32]);

    let (_tw, _plat, net) = net_of(reduced, platform_fee);
    assert_eq!(usdc.0.balance(&f.receiver0), net);
    assert_eq!(usdc.0.balance(&messenger), 0);
}

#[test]
fn forwarding_helper_sends_seventh_decimal_remainder_to_stellar() {
    let env = Env::default();
    env.mock_all_auths();

    let admin = Address::generate(&env);
    let usdc = create_usdc_token(&env, &admin);

    let escrow_contract = env.register(
        crate::contract::EscrowContract,
        (&admin, &BytesN::from_array(&env, &[0u8; 32])),
    );
    let amount: i128 = 1_0000003;
    usdc.1.mint(&escrow_contract, &amount);

    let mock_messenger = env.register(MockTokenMessenger, ());
    let stellar_receiver = Address::generate(&env);

    release_receiver_amount_via_cctp_forwarding_with_messenger(
        &env,
        &usdc.0,
        &escrow_contract,
        &mock_messenger,
        &usdc.0.address,
        amount,
        6,
        &evm_recipient(&env, 0xAB),
        1000,
        &stellar_receiver,
    );

    assert_eq!(usdc.0.balance(&mock_messenger), 1_0000000);
    assert_eq!(usdc.0.balance(&stellar_receiver), 3);
    assert_eq!(usdc.0.balance(&escrow_contract), 0);
}

#[test]
fn extend_contract_ttl_covers_milestone_destinations() {
    use crate::storage::types::DataKey;
    use soroban_sdk::testutils::storage::Persistent;
    use soroban_sdk::testutils::Ledger;

    let env = Env::default();
    env.mock_all_auths();

    let admin = Address::generate(&env);
    let usdc = create_usdc_token(&env, &admin);
    register_messenger(&env, &usdc.0.address);
    let f = base_escrow(&env, &usdc.0.address, 100_000_000, 500);

    let client = create_escrow_contract(&env, &f.admin).client;
    client.initialize_escrow(&f.escrow);
    client.set_cross_chain_destination(&f.receiver0, &0u32, &6, &evm_recipient(&env, 0xAB), &200_000i128);

    // Drop the remaining TTL below the extend threshold so extend_ttl acts.
    env.ledger().with_mut(|li| li.sequence_number += 6_300_000);
    let ttl = || {
        env.as_contract(&client.address, || {
            env.storage().persistent().get_ttl(&DataKey::CrossChainDestination(0))
        })
    };
    let before = ttl();
    client.extend_contract_ttl(&f.admin, &1_000_000u32);
    let after = ttl();

    assert!(after > before, "destination TTL must be extended ({before} -> {after})");
}

#[test]
fn set_destination_rejects_token_circle_cannot_burn() {
    let env = Env::default();
    env.mock_all_auths();

    let admin = Address::generate(&env);
    let usdc = create_usdc_token(&env, &admin);
    let other = create_usdc_token(&env, &admin);
    register_messenger(&env, &usdc.0.address);
    let f = base_escrow(&env, &other.0.address, 50_000_000, 500);

    let client = create_escrow_contract(&env, &f.admin).client;
    client.initialize_escrow(&f.escrow);

    let res = client.try_set_cross_chain_destination(
        &f.receiver0,
        &0u32,
        &6,
        &evm_recipient(&env, 0xAB),
        &200_000i128,
    );
    assert_eq!(res, Err(Ok(CctpError::UnsupportedBurnToken)));
}

#[test]
fn update_clears_destinations_when_trustline_changes() {
    let env = Env::default();
    env.mock_all_auths();

    let admin = Address::generate(&env);
    let usdc = create_usdc_token(&env, &admin);
    let other = create_usdc_token(&env, &admin);
    register_messenger(&env, &usdc.0.address);
    let f = base_escrow(&env, &usdc.0.address, 50_000_000, 500);

    let client = create_escrow_contract(&env, &f.admin).client;
    client.initialize_escrow(&f.escrow);
    client.set_cross_chain_destination(&f.receiver0, &0u32, &6, &evm_recipient(&env, 0xAB), &200_000i128);

    let mut updated = f.escrow.clone();
    updated.trustline = Trustline {
        address: other.0.address.clone(),
    };
    client.update_escrow(&f.admin, &updated);

    assert!(matches!(
        client.try_get_cross_chain_destination(&0u32),
        Err(Ok(CctpError::DestinationNotSet))
    ));
}

// ---------------------------------------------------------------------------
// Cross-chain payouts chosen by the dispute resolver at signing time
// ---------------------------------------------------------------------------

const AMOUNT_EACH: i128 = 50_000_000;
const PLATFORM_FEE: u32 = 500;

fn payout(e: &Env, amount: i128, domain: u32, byte: u8, max_fee: i128) -> CrossChainPayout {
    CrossChainPayout {
        amount,
        destination_domain: domain,
        mint_recipient: evm_recipient(e, byte),
        max_fee,
    }
}

/// What an entry of `amount` receives after the Trustless Work and platform fees.
fn net_of_fees(amount: i128, total: i128) -> i128 {
    let fees = total * 30 / 10_000 + total * PLATFORM_FEE as i128 / 10_000;
    amount * (total - fees) / total
}

fn platform_fee(total: i128) -> i128 {
    total * PLATFORM_FEE as i128 / 10_000
}

fn has_event<E: Event>(env: &Env, expected: &E) -> bool {
    let data = xdr::ScVal::try_from_val(env, &expected.data(env)).unwrap();
    let topics: std::vec::Vec<xdr::ScVal> = expected
        .topics(env)
        .iter()
        .map(|t| xdr::ScVal::try_from_val(env, &t).unwrap())
        .collect();
    env.events().all().events().iter().any(|ev| match &ev.body {
        xdr::ContractEventBody::V0(v0) => v0.data == data && v0.topics.to_vec() == topics,
    })
}

/// A funded escrow with both milestones in dispute, ready for the resolver.
fn disputed_escrow<'a>(
    env: &'a Env,
    support_usdc: bool,
) -> (
    EscrowFixture,
    crate::contract::EscrowContractClient<'a>,
    token::Client<'a>,
    Address,
) {
    let admin = Address::generate(env);
    let usdc = create_usdc_token(env, &admin);
    let messenger = if support_usdc {
        register_messenger(env, &usdc.0.address)
    } else {
        let messenger = Address::from_str(env, CCTP_TOKEN_MESSENGER_STRKEY);
        env.register_at(&messenger, MockTokenMessenger, ());
        messenger
    };

    let f = base_escrow(env, &usdc.0.address, AMOUNT_EACH, PLATFORM_FEE);
    let client = create_escrow_contract(env, &f.admin).client;
    client.initialize_escrow(&f.escrow);
    usdc.1.mint(&client.address, &(AMOUNT_EACH * 2));
    client.dispute_milestones(
        &f.approver,
        &vec![env, 0u32, 1u32],
        &String::from_str(env, "Late delivery"),
    );

    (f, client, usdc.0, messenger)
}

#[test]
fn resolve_dispute_cross_chain_pays_without_a_stellar_address() {
    let env = Env::default();
    env.mock_all_auths();
    let (f, client, usdc, messenger) = disputed_escrow(&env, true);
    let tw_address = Address::generate(&env);

    let mut distributions = Map::new(&env);
    distributions.set(f.approver.clone(), 20_000_000i128);

    client.resolve_dispute_cross_chain(
        &f.dispute_resolver,
        &tw_address,
        &vec![&env, 0u32],
        &distributions,
        &vec![&env, payout(&env, 30_000_000, 6, 0xAB, 200_000)],
    );

    let bridged = net_of_fees(30_000_000, AMOUNT_EACH);
    // Events are only kept for the last invocation: check before any read.
    assert!(has_event(
        &env,
        &CrossChainPayoutSent {
            engagement_id: f.escrow.engagement_id.clone(),
            amount: bridged,
            destination_domain: 6,
            mint_recipient: evm_recipient(&env, 0xAB),
        }
    ));

    assert_eq!(usdc.balance(&messenger), bridged);
    assert_eq!(usdc.balance(&f.receiver0), 0);
    assert_eq!(
        usdc.balance(&f.approver),
        net_of_fees(20_000_000, AMOUNT_EACH)
    );
    assert_eq!(usdc.balance(&tw_address), AMOUNT_EACH * 30 / 10_000);
    assert_eq!(usdc.balance(&f.platform), platform_fee(AMOUNT_EACH));
    // Milestone 1 is still in dispute and its funds stay in the escrow.
    assert_eq!(usdc.balance(&client.address), AMOUNT_EACH);
    let escrow = client.get_escrow();
    assert!(escrow.milestones.get(0).unwrap().dispute.resolved);
    assert!(!escrow.milestones.get(1).unwrap().dispute.resolved);
}

#[test]
fn resolve_dispute_cross_chain_can_pay_everything_on_other_chains() {
    // No Stellar entry at all: two payouts to two different chains.
    let env = Env::default();
    env.mock_all_auths();
    let (f, client, usdc, messenger) = disputed_escrow(&env, true);
    let tw_address = Address::generate(&env);
    let total = AMOUNT_EACH * 2;

    client.resolve_dispute_cross_chain(
        &f.dispute_resolver,
        &tw_address,
        &vec![&env, 0u32, 1u32],
        &Map::new(&env),
        &vec![
            &env,
            payout(&env, 70_000_000, 6, 0xAB, 200_000),
            payout(&env, 30_000_000, 3, 0xCD, 200_000),
        ],
    );

    let to_base = net_of_fees(70_000_000, total);
    // The truncation remainder lands on the last payout.
    let to_arbitrum = total - total * 30 / 10_000 - platform_fee(total) - to_base;
    assert!(has_event(
        &env,
        &CrossChainPayoutSent {
            engagement_id: f.escrow.engagement_id.clone(),
            amount: to_base,
            destination_domain: 6,
            mint_recipient: evm_recipient(&env, 0xAB),
        }
    ));
    assert!(has_event(
        &env,
        &CrossChainPayoutSent {
            engagement_id: f.escrow.engagement_id.clone(),
            amount: to_arbitrum,
            destination_domain: 3,
            mint_recipient: evm_recipient(&env, 0xCD),
        }
    ));

    let dust = to_base % 10 + to_arbitrum % 10;
    assert_eq!(usdc.balance(&messenger), to_base + to_arbitrum - dust);
    assert_eq!(usdc.balance(&f.platform), platform_fee(total) + dust);
    assert_eq!(usdc.balance(&client.address), 0);
}

#[test]
fn resolve_dispute_ignores_the_registered_milestone_destination() {
    // A milestone's registered destination plays no part in a dispute: only
    // the payouts the resolver passes cross chains.
    let env = Env::default();
    env.mock_all_auths();
    let (f, client, usdc, messenger) = disputed_escrow(&env, true);
    client.set_cross_chain_destination(
        &f.receiver0,
        &0u32,
        &6,
        &evm_recipient(&env, 0xCD),
        &200_000i128,
    );

    let mut distributions = Map::new(&env);
    distributions.set(f.receiver0.clone(), AMOUNT_EACH);
    client.resolve_dispute(
        &f.dispute_resolver,
        &Address::generate(&env),
        &vec![&env, 0u32],
        &distributions,
    );

    assert_eq!(usdc.balance(&messenger), 0);
    assert_eq!(
        usdc.balance(&f.receiver0),
        net_of_fees(AMOUNT_EACH, AMOUNT_EACH)
    );
}

#[test]
fn withdraw_remaining_cross_chain_pays_without_a_stellar_address() {
    let env = Env::default();
    env.mock_all_auths();
    let (f, client, usdc, messenger) = disputed_escrow(&env, true);
    let tw_address = Address::generate(&env);

    let mut distributions = Map::new(&env);
    distributions.set(f.approver.clone(), AMOUNT_EACH * 2);
    client.resolve_dispute(
        &f.dispute_resolver,
        &tw_address,
        &vec![&env, 0u32, 1u32],
        &distributions,
    );
    let platform_before = usdc.balance(&f.platform);

    // Funds that arrive after every milestone is settled.
    let late = 10_000_000i128;
    token::StellarAssetClient::new(&env, &usdc.address).mint(&client.address, &late);

    client.withdraw_remaining_cross_chain(
        &f.dispute_resolver,
        &tw_address,
        &Map::new(&env),
        &vec![&env, payout(&env, late, 3, 0x11, 50_000)],
    );

    assert_eq!(usdc.balance(&messenger), net_of_fees(late, late));
    assert_eq!(
        usdc.balance(&f.platform) - platform_before,
        platform_fee(late)
    );
    assert_eq!(usdc.balance(&client.address), 0);
}

#[test]
fn cross_chain_payout_sends_the_seventh_decimal_to_the_platform() {
    let env = Env::default();
    env.mock_all_auths();
    let (f, client, usdc, messenger) = disputed_escrow(&env, true);

    // 12_345_679 stroops nets to an amount with a non-zero 7th decimal.
    let share = 12_345_679i128;
    let mut distributions = Map::new(&env);
    distributions.set(f.approver.clone(), AMOUNT_EACH - share);

    client.resolve_dispute_cross_chain(
        &f.dispute_resolver,
        &Address::generate(&env),
        &vec![&env, 0u32],
        &distributions,
        &vec![&env, payout(&env, share, 6, 0xAB, 10_000)],
    );

    let bridged = net_of_fees(share, AMOUNT_EACH);
    let dust = bridged % 10;
    assert!(dust > 0);
    assert_eq!(usdc.balance(&messenger), bridged - dust);
    assert_eq!(usdc.balance(&f.platform), platform_fee(AMOUNT_EACH) + dust);
}

#[test]
fn cross_chain_payouts_and_distributions_must_match_the_milestones() {
    let env = Env::default();
    env.mock_all_auths();
    let (f, client, _usdc, _messenger) = disputed_escrow(&env, true);

    let mut distributions = Map::new(&env);
    distributions.set(f.approver.clone(), 20_000_000i128);

    let short = client.try_resolve_dispute_cross_chain(
        &f.dispute_resolver,
        &Address::generate(&env),
        &vec![&env, 0u32],
        &distributions,
        &vec![&env, payout(&env, 20_000_000, 6, 0xAB, 10_000)],
    );
    assert_eq!(
        short,
        Err(Ok(EscrowError::DistributionsMustEqualEscrowBalance))
    );

    let zero = client.try_resolve_dispute_cross_chain(
        &f.dispute_resolver,
        &Address::generate(&env),
        &vec![&env, 0u32],
        &Map::new(&env),
        &vec![
            &env,
            payout(&env, AMOUNT_EACH, 6, 0xAB, 10_000),
            payout(&env, 0, 3, 0xCD, 10_000),
        ],
    );
    assert_eq!(
        zero,
        Err(Ok(EscrowError::AmountsToBeTransferredShouldBePositive))
    );
}

#[test]
fn cross_chain_payouts_are_capped_per_transaction() {
    let env = Env::default();
    env.mock_all_auths();
    let (f, client, _usdc, _messenger) = disputed_escrow(&env, true);

    let mut cross_chain = vec![&env];
    for i in 0..6u8 {
        let share = AMOUNT_EACH / 6 + if i == 0 { AMOUNT_EACH % 6 } else { 0 };
        cross_chain.push_back(payout(&env, share, 6, i + 1, 10_000));
    }

    let res = client.try_resolve_dispute_cross_chain(
        &f.dispute_resolver,
        &Address::generate(&env),
        &vec![&env, 0u32],
        &Map::new(&env),
        &cross_chain,
    );
    assert_eq!(res, Err(Ok(EscrowError::TooManyCrossChainPayouts)));
}

#[test]
fn cross_chain_payout_rejects_a_bad_destination() {
    let env = Env::default();
    env.mock_all_auths();
    let (f, client, _usdc, _messenger) = disputed_escrow(&env, true);

    let cases = [
        (
            payout(&env, AMOUNT_EACH, 27, 0xAB, 10_000),
            EscrowError::CrossChainInvalidDestinationDomain,
        ),
        (
            payout(&env, AMOUNT_EACH, 6, 0x00, 10_000),
            EscrowError::CrossChainInvalidRecipient,
        ),
        // 10% of what the payout carries after fees is the ceiling.
        (
            payout(
                &env,
                AMOUNT_EACH,
                6,
                0xAB,
                net_of_fees(AMOUNT_EACH, AMOUNT_EACH) / 10 + 1,
            ),
            EscrowError::CrossChainMaxFeeExceedsCap,
        ),
    ];
    for (bad, expected) in cases {
        let res = client.try_resolve_dispute_cross_chain(
            &f.dispute_resolver,
            &Address::generate(&env),
            &vec![&env, 0u32],
            &Map::new(&env),
            &vec![&env, bad],
        );
        assert_eq!(res, Err(Ok(expected)));
    }
}

#[test]
fn cross_chain_payout_rejects_a_token_circle_cannot_burn() {
    let env = Env::default();
    env.mock_all_auths();
    let (f, client, _usdc, _messenger) = disputed_escrow(&env, false);

    let res = client.try_resolve_dispute_cross_chain(
        &f.dispute_resolver,
        &Address::generate(&env),
        &vec![&env, 0u32],
        &Map::new(&env),
        &vec![&env, payout(&env, AMOUNT_EACH, 6, 0xAB, 10_000)],
    );
    assert_eq!(res, Err(Ok(EscrowError::CrossChainUnsupportedBurnToken)));
}

#[test]
fn only_a_dispute_resolver_can_pay_cross_chain() {
    let env = Env::default();
    env.mock_all_auths();
    let (f, client, _usdc, _messenger) = disputed_escrow(&env, true);

    let res = client.try_resolve_dispute_cross_chain(
        &f.approver,
        &Address::generate(&env),
        &vec![&env, 0u32],
        &Map::new(&env),
        &vec![&env, payout(&env, AMOUNT_EACH, 6, 0xAB, 10_000)],
    );
    assert_eq!(
        res,
        Err(Ok(EscrowError::OnlyDisputeResolverCanExecuteThisFunction))
    );
}
