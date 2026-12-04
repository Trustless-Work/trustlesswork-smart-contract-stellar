use soroban_sdk::token::Client as TokenClient;
use soroban_sdk::{Address, Env, Map, String, Vec};

use super::StandardFeeResult;
use crate::error::EscrowError;
use crate::events::handler::CrossChainPayoutSent;
use crate::modules::cctp::release::{
    release_receiver_amount_via_cctp_forwarding, validate_burn_token, validate_destination,
};
use crate::modules::math::{mul_div_wide, BasicArithmetic, BasicMath};
use crate::storage::types::CrossChainPayout;

/// Each cross-chain payout adds an approve and a burn to the transaction.
const MAX_CROSS_CHAIN_PAYOUTS: u32 = 5;

pub fn calculate_and_distribute_fees(
    e: &Env,
    token_client: &TokenClient,
    contract_address: &Address,
    trustless_work_address: &Address,
    platform_address: &Address,
    fee_result: &StandardFeeResult,
    distributions: &Map<Address, i128>,
    cross_chain: &Vec<CrossChainPayout>,
    engagement_id: &String,
    total: i128,
) -> Result<Vec<(Address, i128)>, EscrowError> {
    if total <= 0 {
        return Err(EscrowError::TotalAmountCannotBeZero);
    }
    if cross_chain.len() > MAX_CROSS_CHAIN_PAYOUTS {
        return Err(EscrowError::TooManyCrossChainPayouts);
    }

    // Use pre-computed global fees to guarantee exact fee payment regardless of
    // how many recipients there are (per-recipient flooring would under-collect fees).
    let global_trustless_fee = fee_result.trustless_work_fee;
    let global_platform_fee = fee_result.platform_fee;
    let total_fees = BasicMath::safe_add(global_trustless_fee, global_platform_fee)?;
    let distributable = BasicMath::safe_sub(total, total_fees)?;

    // Distribute the net amount pro-rata to each recipient.
    let mut net_distributions: Vec<(Address, i128)> = Vec::new(e);
    for (addr, amount) in distributions.iter() {
        if amount > 0 {
            let net_amount = mul_div_wide(e, amount, distributable, total)?;
            if net_amount > 0 {
                net_distributions.push_back((addr.clone(), net_amount));
            }
        }
    }
    let mut total_net: i128 = 0;
    let mut bridged: Vec<(CrossChainPayout, i128)> = Vec::new(e);
    for payout in cross_chain.iter() {
        let net_amount = mul_div_wide(e, payout.amount, distributable, total)?;
        if net_amount > 0 {
            total_net = BasicMath::safe_add(total_net, net_amount)?;
            bridged.push_back((payout, net_amount));
        }
    }

    // Assign any remainder from integer-division truncation to the last recipient
    // (the last cross-chain payout when none is on Stellar) to guarantee
    // sum(all transfers) == total and no funds are stranded.
    if !net_distributions.is_empty() || !bridged.is_empty() {
        for (_, net_amount) in net_distributions.iter() {
            total_net = BasicMath::safe_add(total_net, net_amount)?;
        }
        let total_out = BasicMath::safe_add(total_fees, total_net)?;
        let remainder = BasicMath::safe_sub(total, total_out)?;
        if remainder > 0 && !net_distributions.is_empty() {
            let last_idx = net_distributions.len() - 1;
            let (last_addr, last_amount) = net_distributions.get(last_idx).unwrap();
            net_distributions.set(
                last_idx,
                (last_addr, BasicMath::safe_add(last_amount, remainder)?),
            );
        } else if remainder > 0 {
            let last_idx = bridged.len() - 1;
            let (last_payout, last_amount) = bridged.get(last_idx).unwrap();
            bridged.set(
                last_idx,
                (last_payout, BasicMath::safe_add(last_amount, remainder)?),
            );
        }
    }

    if !bridged.is_empty() {
        validate_burn_token(e, &token_client.address)?;
    }
    for (payout, net_amount) in bridged.iter() {
        validate_destination(
            payout.destination_domain,
            &payout.mint_recipient,
            payout.max_fee,
            net_amount,
        )?;
    }

    if global_trustless_fee > 0 {
        token_client.transfer(
            contract_address,
            trustless_work_address,
            &global_trustless_fee,
        );
    }
    if global_platform_fee > 0 {
        token_client.transfer(contract_address, platform_address, &global_platform_fee);
    }

    for (addr, net_amount) in net_distributions.iter() {
        token_client.transfer(contract_address, &addr, &net_amount);
    }

    // CCTP carries 6 decimals; the 7th goes to the platform.
    for (payout, amount) in bridged.iter() {
        release_receiver_amount_via_cctp_forwarding(
            e,
            token_client,
            contract_address,
            &token_client.address,
            amount,
            payout.destination_domain,
            &payout.mint_recipient,
            payout.max_fee,
            platform_address,
        );
        CrossChainPayoutSent {
            engagement_id: engagement_id.clone(),
            amount,
            destination_domain: payout.destination_domain,
            mint_recipient: payout.mint_recipient,
        }
        .publish(e);
    }

    Ok(net_distributions)
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::testutils::Address as _;
    use soroban_sdk::{token, Address, Env};

    #[test]
    fn rejects_zero_total() {
        let e = Env::default();
        let admin = Address::generate(&e);
        let sac = e.register_stellar_asset_contract_v2(admin);
        let token_client = token::Client::new(&e, &sac.address());

        let contract = Address::generate(&e);
        let tw = Address::generate(&e);
        let platform = Address::generate(&e);
        let fee_result = StandardFeeResult {
            trustless_work_fee: 0,
            platform_fee: 0,
            receiver_amount: 0,
        };
        let distributions: Map<Address, i128> = Map::new(&e);

        let result = calculate_and_distribute_fees(
            &e,
            &token_client,
            &contract,
            &tw,
            &platform,
            &fee_result,
            &distributions,
            &Vec::new(&e),
            &String::from_str(&e, "eng"),
            0,
        );
        assert_eq!(result.err(), Some(EscrowError::TotalAmountCannotBeZero));
    }
}
