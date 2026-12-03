extern crate std;

use crate::error::{CctpError, EscrowError};
use crate::events::handler::CrossChainPayout;
use crate::modules::cctp::constants::{cctp_forward_hook_data, CCTP_TOKEN_MESSENGER_STRKEY};
use crate::modules::cctp::release::{
    release_receiver_amount_via_cctp_forwarding_with_messenger,
};
use crate::storage::types::{
    CrossChainDestination, Dispute, Escrow, Milestone, MilestoneApprovals, Roles, Trustline,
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

struct EscrowFixture {
    escrow: Escrow,
    receiver: Address,
    admin: Address,
    approver: Address,
    release_signer: Address,
    platform: Address,
    dispute_resolver: Address,
}

fn base_escrow(env: &Env, usdc: &Address, amount: i128, platform_fee: u32) -> EscrowFixture {
    let admin = Address::generate(env);
    let approver = Address::generate(env);
    let release_signer = Address::generate(env);
    let platform = Address::generate(env);
    let receiver = Address::generate(env);
    let dispute_resolver = Address::generate(env);

    let roles = Roles {
        approvers: vec![env, approver.clone()],
        service_providers: vec![env, Address::generate(env)],
        platform: platform.clone(),
        release_signers: vec![env, release_signer.clone()],
        dispute_resolvers: vec![env, dispute_resolver.clone()],
        receiver: receiver.clone(),
        admin: admin.clone(),
        observers: vec![env],
    };

    let escrow = Escrow {
        engagement_id: String::from_str(env, "cctp_test"),
        title: String::from_str(env, "CCTP Test"),
        description: String::from_str(env, "Cross-chain release"),
        roles,
        amount,
        platform_fee,
        milestones: vec![
            env,
            Milestone {
                description: String::from_str(env, "M1"),
                status: String::from_str(env, "Completed"),
                evidence: String::from_str(env, "Done"),
                approvals: MilestoneApprovals {
                    target: 1,
                    approval_count: 0,
                    approved_by: vec![env],
                },
            },
        ],
        dispute: Dispute {
            is_disputed: false,
            reason: String::from_str(env, ""),
            resolved: false,
        },
        released: false,
        trustline: Trustline {
            address: usdc.clone(),
        },
        receiver_memo: 0,
    };

    EscrowFixture {
        escrow,
        receiver,
        admin,
        approver,
        release_signer,
        platform,
        dispute_resolver,
    }
}

#[test]
fn release_routes_to_cctp_when_receiver_registered_destination() {
    let env = Env::default();
    env.mock_all_auths();

    let admin = Address::generate(&env);
    let usdc = create_usdc_token(&env, &admin);

    let messenger = register_messenger(&env, &usdc.0.address);

    let amount: i128 = 100_000_000;
    let platform_fee: u32 = 500;
    let f = base_escrow(&env, &usdc.0.address, amount, platform_fee);
    let tw_address = Address::generate(&env);

    let client = create_escrow_contract(&env, &f.admin).client;
    client.initialize_escrow(&f.escrow);
    usdc.1.mint(&client.address, &amount);

    client.set_cross_chain_destination(&f.receiver, &6, &evm_recipient(&env, 0xAB), &200_000i128);

    client.approve_milestones(&vec![&env, 0u32], &f.approver);
    client.release_funds(&f.release_signer, &tw_address);

    let tw_fee = amount * 30 / 10_000;
    let platform_commission = amount * platform_fee as i128 / 10_000;
    let receiver_amount = amount - tw_fee - platform_commission;

    assert_eq!(usdc.0.balance(&tw_address), tw_fee);
    assert_eq!(usdc.0.balance(&f.platform), platform_commission);
    assert_eq!(usdc.0.balance(&messenger), receiver_amount);
    assert_eq!(usdc.0.balance(&f.receiver), 0);
    assert_eq!(usdc.0.balance(&client.address), 0);
}

#[test]
fn release_stays_on_stellar_without_registered_destination() {
    let env = Env::default();
    env.mock_all_auths();

    let admin = Address::generate(&env);
    let usdc = create_usdc_token(&env, &admin);

    let amount: i128 = 100_000_000;
    let platform_fee: u32 = 500;
    let f = base_escrow(&env, &usdc.0.address, amount, platform_fee);
    let tw_address = Address::generate(&env);

    let client = create_escrow_contract(&env, &f.admin).client;
    client.initialize_escrow(&f.escrow);
    usdc.1.mint(&client.address, &amount);

    client.approve_milestones(&vec![&env, 0u32], &f.approver);
    client.release_funds(&f.release_signer, &tw_address);

    let receiver_amount =
        amount - (amount * 30 / 10_000) - (amount * platform_fee as i128 / 10_000);
    assert_eq!(usdc.0.balance(&f.receiver), receiver_amount);
}

#[test]
fn only_receiver_can_set_destination() {
    let env = Env::default();
    env.mock_all_auths();

    let admin = Address::generate(&env);
    let usdc = create_usdc_token(&env, &admin);

    let amount: i128 = 100_000_000;
    let f = base_escrow(&env, &usdc.0.address, amount, 500);

    let client = create_escrow_contract(&env, &f.admin).client;
    client.initialize_escrow(&f.escrow);

    let res = client.try_set_cross_chain_destination(
        &f.release_signer,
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
fn set_destination_rejects_invalid_domain() {
    let env = Env::default();
    env.mock_all_auths();

    let admin = Address::generate(&env);
    let usdc = create_usdc_token(&env, &admin);

    let amount: i128 = 100_000_000;
    let f = base_escrow(&env, &usdc.0.address, amount, 500);

    let client = create_escrow_contract(&env, &f.admin).client;
    client.initialize_escrow(&f.escrow);

    let res =
        client.try_set_cross_chain_destination(&f.receiver, &999, &evm_recipient(&env, 0xAB), &200_000i128);
    assert_eq!(res, Err(Ok(CctpError::InvalidDestinationDomain)));
}

#[test]
fn set_destination_rejects_zero_recipient() {
    let env = Env::default();
    env.mock_all_auths();

    let admin = Address::generate(&env);
    let usdc = create_usdc_token(&env, &admin);

    let amount: i128 = 100_000_000;
    let f = base_escrow(&env, &usdc.0.address, amount, 500);

    let client = create_escrow_contract(&env, &f.admin).client;
    client.initialize_escrow(&f.escrow);

    let res = client.try_set_cross_chain_destination(
        &f.receiver,
        &6,
        &BytesN::from_array(&env, &[0u8; 32]),
        &200_000i128,
    );
    assert_eq!(res, Err(Ok(CctpError::InvalidRecipient)));
}

#[test]
fn set_destination_rejects_max_fee_exceeding_cap() {
    let env = Env::default();
    env.mock_all_auths();

    let admin = Address::generate(&env);
    let usdc = create_usdc_token(&env, &admin);
    register_messenger(&env, &usdc.0.address);

    // amount = 100_000_000 -> cap is amount / 10 = 10_000_000.
    let amount: i128 = 100_000_000;
    let f = base_escrow(&env, &usdc.0.address, amount, 500);

    let client = create_escrow_contract(&env, &f.admin).client;
    client.initialize_escrow(&f.escrow);

    let too_high = client.try_set_cross_chain_destination(
        &f.receiver,
        &6,
        &evm_recipient(&env, 0xAB),
        &10_000_001i128,
    );
    assert_eq!(too_high, Err(Ok(CctpError::MaxFeeExceedsCap)));

    let negative = client.try_set_cross_chain_destination(
        &f.receiver,
        &6,
        &evm_recipient(&env, 0xAB),
        &-1i128,
    );
    assert_eq!(negative, Err(Ok(CctpError::MaxFeeExceedsCap)));

    // Exactly at the cap is fine.
    let at_cap =
        client.try_set_cross_chain_destination(&f.receiver, &6, &evm_recipient(&env, 0xAB), &10_000_000i128);
    assert!(at_cap.is_ok());
}

#[test]
fn receiver_can_clear_destination_to_revert_to_stellar() {
    let env = Env::default();
    env.mock_all_auths();

    let admin = Address::generate(&env);
    let usdc = create_usdc_token(&env, &admin);
    register_messenger(&env, &usdc.0.address);

    let amount: i128 = 100_000_000;
    let platform_fee: u32 = 500;
    let f = base_escrow(&env, &usdc.0.address, amount, platform_fee);
    let tw_address = Address::generate(&env);

    let client = create_escrow_contract(&env, &f.admin).client;
    client.initialize_escrow(&f.escrow);
    usdc.1.mint(&client.address, &amount);

    client.set_cross_chain_destination(&f.receiver, &6, &evm_recipient(&env, 0xAB), &200_000i128);
    client.clear_cross_chain_destination(&f.receiver);

    client.approve_milestones(&vec![&env, 0u32], &f.approver);
    client.release_funds(&f.release_signer, &tw_address);

    let receiver_amount =
        amount - (amount * 30 / 10_000) - (amount * platform_fee as i128 / 10_000);
    assert_eq!(usdc.0.balance(&f.receiver), receiver_amount);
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
fn update_keeps_destination_when_receiver_and_amount_are_unchanged() {
    let env = Env::default();
    env.mock_all_auths();

    let admin = Address::generate(&env);
    let usdc = create_usdc_token(&env, &admin);
    register_messenger(&env, &usdc.0.address);
    let f = base_escrow(&env, &usdc.0.address, 100_000_000, 500);

    let client = create_escrow_contract(&env, &f.admin).client;
    client.initialize_escrow(&f.escrow);
    client.set_cross_chain_destination(&f.receiver, &6, &evm_recipient(&env, 0xAB), &200_000i128);

    let mut updated = f.escrow.clone();
    updated.title = String::from_str(&env, "Renamed");
    client.update_escrow(&f.admin, &updated);

    assert!(client.try_get_cross_chain_destination().is_ok());
}

#[test]
fn update_clears_destination_when_receiver_changes() {
    let env = Env::default();
    env.mock_all_auths();

    let admin = Address::generate(&env);
    let usdc = create_usdc_token(&env, &admin);
    register_messenger(&env, &usdc.0.address);
    let f = base_escrow(&env, &usdc.0.address, 100_000_000, 500);

    let client = create_escrow_contract(&env, &f.admin).client;
    client.initialize_escrow(&f.escrow);
    client.set_cross_chain_destination(&f.receiver, &6, &evm_recipient(&env, 0xAB), &200_000i128);

    let mut updated = f.escrow.clone();
    updated.roles.receiver = Address::generate(&env);
    client.update_escrow(&f.admin, &updated);

    assert!(matches!(
        client.try_get_cross_chain_destination(),
        Err(Ok(CctpError::DestinationNotSet))
    ));
}

#[test]
fn update_clears_destination_when_amount_changes() {
    let env = Env::default();
    env.mock_all_auths();

    let admin = Address::generate(&env);
    let usdc = create_usdc_token(&env, &admin);
    register_messenger(&env, &usdc.0.address);
    let f = base_escrow(&env, &usdc.0.address, 100_000_000, 500);

    let client = create_escrow_contract(&env, &f.admin).client;
    client.initialize_escrow(&f.escrow);
    client.set_cross_chain_destination(&f.receiver, &6, &evm_recipient(&env, 0xAB), &200_000i128);

    let mut updated = f.escrow.clone();
    updated.amount = 1_000_000;
    client.update_escrow(&f.admin, &updated);

    assert!(matches!(
        client.try_get_cross_chain_destination(),
        Err(Ok(CctpError::DestinationNotSet))
    ));
}

#[test]
fn extend_contract_ttl_covers_the_destination() {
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
    client.set_cross_chain_destination(&f.receiver, &6, &evm_recipient(&env, 0xAB), &200_000i128);

    // Drop the remaining TTL below the extend threshold so extend_ttl acts.
    env.ledger().with_mut(|li| li.sequence_number += 6_300_000);
    let ttl = || {
        env.as_contract(&client.address, || {
            env.storage().persistent().get_ttl(&DataKey::CrossChainDestination)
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
    let f = base_escrow(&env, &other.0.address, 100_000_000, 500);

    let client = create_escrow_contract(&env, &f.admin).client;
    client.initialize_escrow(&f.escrow);

    let res = client.try_set_cross_chain_destination(
        &f.receiver,
        &6,
        &evm_recipient(&env, 0xAB),
        &200_000i128,
    );
    assert_eq!(res, Err(Ok(CctpError::UnsupportedBurnToken)));
}

#[test]
fn update_clears_destination_when_trustline_changes() {
    let env = Env::default();
    env.mock_all_auths();

    let admin = Address::generate(&env);
    let usdc = create_usdc_token(&env, &admin);
    let other = create_usdc_token(&env, &admin);
    register_messenger(&env, &usdc.0.address);
    let f = base_escrow(&env, &usdc.0.address, 100_000_000, 500);

    let client = create_escrow_contract(&env, &f.admin).client;
    client.initialize_escrow(&f.escrow);
    client.set_cross_chain_destination(&f.receiver, &6, &evm_recipient(&env, 0xAB), &200_000i128);

    let mut updated = f.escrow.clone();
    updated.trustline = Trustline {
        address: other.0.address.clone(),
    };
    client.update_escrow(&f.admin, &updated);

    assert!(matches!(
        client.try_get_cross_chain_destination(),
        Err(Ok(CctpError::DestinationNotSet))
    ));
}

// ---------------------------------------------------------------------------
// Cross-chain payouts chosen by the dispute resolver at signing time
// ---------------------------------------------------------------------------

const AMOUNT: i128 = 100_000_000;
const PLATFORM_FEE: u32 = 500;

fn destination(e: &Env, domain: u32, byte: u8, max_fee: i128) -> CrossChainDestination {
    CrossChainDestination {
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

/// A funded escrow in dispute, ready for the resolver.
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

    let f = base_escrow(env, &usdc.0.address, AMOUNT, PLATFORM_FEE);
    let client = create_escrow_contract(env, &f.admin).client;
    client.initialize_escrow(&f.escrow);
    usdc.1.mint(&client.address, &AMOUNT);
    client.dispute_escrow(&f.approver, &String::from_str(env, "Late delivery"));

    (f, client, usdc.0, messenger)
}

#[test]
fn resolve_dispute_cross_chain_burns_only_the_chosen_entries() {
    let env = Env::default();
    env.mock_all_auths();
    let (f, client, usdc, messenger) = disputed_escrow(&env, true);
    let tw_address = Address::generate(&env);

    let mut distributions = Map::new(&env);
    distributions.set(f.receiver.clone(), 60_000_000i128);
    distributions.set(f.approver.clone(), 40_000_000i128);
    let mut cross_chain = Map::new(&env);
    cross_chain.set(f.receiver.clone(), destination(&env, 6, 0xAB, 200_000));

    client.resolve_dispute_cross_chain(
        &f.dispute_resolver,
        &tw_address,
        &distributions,
        &cross_chain,
    );

    let receiver_net = net_of_fees(60_000_000, AMOUNT);
    let approver_net = net_of_fees(40_000_000, AMOUNT);
    // Events are only kept for the last invocation: check before any read.
    assert!(has_event(
        &env,
        &CrossChainPayout {
            engagement_id: f.escrow.engagement_id.clone(),
            recipient: f.receiver.clone(),
            amount: receiver_net,
            destination_domain: 6,
            mint_recipient: evm_recipient(&env, 0xAB),
        }
    ));

    assert_eq!(usdc.balance(&messenger), receiver_net);
    assert_eq!(usdc.balance(&f.receiver), 0);
    assert_eq!(usdc.balance(&f.approver), approver_net);
    assert_eq!(usdc.balance(&tw_address), AMOUNT * 30 / 10_000);
    assert_eq!(
        usdc.balance(&f.platform),
        AMOUNT * PLATFORM_FEE as i128 / 10_000
    );
    assert_eq!(usdc.balance(&client.address), 0);
    assert!(client.get_escrow().dispute.resolved);
}

#[test]
fn resolve_dispute_cross_chain_ignores_the_registered_destination_for_others() {
    // The receiver's registered destination plays no part in a dispute: only
    // the entries the resolver passes cross chains.
    let env = Env::default();
    env.mock_all_auths();
    let (f, client, usdc, messenger) = disputed_escrow(&env, true);
    let tw_address = Address::generate(&env);
    client.set_cross_chain_destination(&f.receiver, &6, &evm_recipient(&env, 0xCD), &200_000i128);

    let mut distributions = Map::new(&env);
    distributions.set(f.receiver.clone(), AMOUNT);
    client.resolve_dispute(&f.dispute_resolver, &tw_address, &distributions);

    assert_eq!(usdc.balance(&messenger), 0);
    assert_eq!(usdc.balance(&f.receiver), net_of_fees(AMOUNT, AMOUNT));
}

#[test]
fn withdraw_remaining_cross_chain_burns_only_the_chosen_entries() {
    let env = Env::default();
    env.mock_all_auths();
    let (f, client, usdc, messenger) = disputed_escrow(&env, true);
    let tw_address = Address::generate(&env);

    let mut distributions = Map::new(&env);
    distributions.set(f.approver.clone(), AMOUNT);
    client.resolve_dispute(&f.dispute_resolver, &tw_address, &distributions);

    // Funds that arrive after the resolution are withdrawn by the resolver.
    let late = 10_000_000i128;
    token::StellarAssetClient::new(&env, &usdc.address).mint(&client.address, &late);

    let mut leftovers = Map::new(&env);
    leftovers.set(f.receiver.clone(), late);
    let mut cross_chain = Map::new(&env);
    cross_chain.set(f.receiver.clone(), destination(&env, 3, 0x11, 50_000));

    client.withdraw_remaining_cross_chain(
        &f.dispute_resolver,
        &tw_address,
        &leftovers,
        &cross_chain,
    );

    assert_eq!(usdc.balance(&messenger), net_of_fees(late, late));
    assert_eq!(usdc.balance(&f.receiver), 0);
    assert_eq!(usdc.balance(&client.address), 0);
}

#[test]
fn cross_chain_payout_sends_the_seventh_decimal_to_its_stellar_address() {
    let env = Env::default();
    env.mock_all_auths();
    let (f, client, usdc, messenger) = disputed_escrow(&env, true);
    let tw_address = Address::generate(&env);

    // 12_345_679 stroops nets to an amount with a non-zero 7th decimal.
    let receiver_share = 12_345_679i128;
    let mut distributions = Map::new(&env);
    distributions.set(f.receiver.clone(), receiver_share);
    distributions.set(f.approver.clone(), AMOUNT - receiver_share);
    let mut cross_chain = Map::new(&env);
    cross_chain.set(f.receiver.clone(), destination(&env, 6, 0xAB, 10_000));

    client.resolve_dispute_cross_chain(
        &f.dispute_resolver,
        &tw_address,
        &distributions,
        &cross_chain,
    );

    let paid = usdc.balance(&messenger) + usdc.balance(&f.receiver);
    assert!(usdc.balance(&f.receiver) > 0 && usdc.balance(&f.receiver) < 10);
    assert_eq!(usdc.balance(&messenger) % 10, 0);
    assert_eq!(usdc.balance(&client.address), 0);
    assert!(paid >= net_of_fees(receiver_share, AMOUNT));
}

#[test]
fn cross_chain_payout_must_be_one_of_the_distributions() {
    let env = Env::default();
    env.mock_all_auths();
    let (f, client, _usdc, _messenger) = disputed_escrow(&env, true);

    let mut distributions = Map::new(&env);
    distributions.set(f.approver.clone(), AMOUNT);
    let mut cross_chain = Map::new(&env);
    cross_chain.set(f.receiver.clone(), destination(&env, 6, 0xAB, 200_000));

    let res = client.try_resolve_dispute_cross_chain(
        &f.dispute_resolver,
        &Address::generate(&env),
        &distributions,
        &cross_chain,
    );
    assert_eq!(
        res,
        Err(Ok(EscrowError::CrossChainPayoutNotInDistributions))
    );
}

#[test]
fn cross_chain_payouts_are_capped_per_transaction() {
    let env = Env::default();
    env.mock_all_auths();
    let (f, client, _usdc, _messenger) = disputed_escrow(&env, true);

    let mut distributions = Map::new(&env);
    let mut cross_chain = Map::new(&env);
    for i in 0..6u8 {
        let addr = Address::generate(&env);
        distributions.set(
            addr.clone(),
            AMOUNT / 6 + if i == 0 { AMOUNT % 6 } else { 0 },
        );
        cross_chain.set(addr, destination(&env, 6, i + 1, 10_000));
    }

    let res = client.try_resolve_dispute_cross_chain(
        &f.dispute_resolver,
        &Address::generate(&env),
        &distributions,
        &cross_chain,
    );
    assert_eq!(res, Err(Ok(EscrowError::TooManyCrossChainPayouts)));
}

#[test]
fn cross_chain_payout_rejects_a_bad_destination() {
    let env = Env::default();
    env.mock_all_auths();
    let (f, client, _usdc, _messenger) = disputed_escrow(&env, true);
    let mut distributions = Map::new(&env);
    distributions.set(f.receiver.clone(), AMOUNT);

    let cases = [
        (
            destination(&env, 27, 0xAB, 10_000),
            EscrowError::CrossChainInvalidDestinationDomain,
        ),
        (
            destination(&env, 6, 0x00, 10_000),
            EscrowError::CrossChainInvalidRecipient,
        ),
        // 10% of what the entry receives after fees is the ceiling.
        (
            destination(&env, 6, 0xAB, net_of_fees(AMOUNT, AMOUNT) / 10 + 1),
            EscrowError::CrossChainMaxFeeExceedsCap,
        ),
    ];
    for (dest, expected) in cases {
        let mut cross_chain = Map::new(&env);
        cross_chain.set(f.receiver.clone(), dest);
        let res = client.try_resolve_dispute_cross_chain(
            &f.dispute_resolver,
            &Address::generate(&env),
            &distributions,
            &cross_chain,
        );
        assert_eq!(res, Err(Ok(expected)));
    }
}

#[test]
fn cross_chain_payout_rejects_a_token_circle_cannot_burn() {
    let env = Env::default();
    env.mock_all_auths();
    let (f, client, _usdc, _messenger) = disputed_escrow(&env, false);

    let mut distributions = Map::new(&env);
    distributions.set(f.receiver.clone(), AMOUNT);
    let mut cross_chain = Map::new(&env);
    cross_chain.set(f.receiver.clone(), destination(&env, 6, 0xAB, 10_000));

    let res = client.try_resolve_dispute_cross_chain(
        &f.dispute_resolver,
        &Address::generate(&env),
        &distributions,
        &cross_chain,
    );
    assert_eq!(res, Err(Ok(EscrowError::CrossChainUnsupportedBurnToken)));
}

#[test]
fn only_a_dispute_resolver_can_pay_cross_chain() {
    let env = Env::default();
    env.mock_all_auths();
    let (f, client, _usdc, _messenger) = disputed_escrow(&env, true);

    let mut distributions = Map::new(&env);
    distributions.set(f.receiver.clone(), AMOUNT);
    let mut cross_chain = Map::new(&env);
    cross_chain.set(f.receiver.clone(), destination(&env, 6, 0xAB, 10_000));

    let res = client.try_resolve_dispute_cross_chain(
        &f.approver,
        &Address::generate(&env),
        &distributions,
        &cross_chain,
    );
    assert_eq!(
        res,
        Err(Ok(EscrowError::OnlyDisputeResolverCanExecuteThisFunction))
    );
}
