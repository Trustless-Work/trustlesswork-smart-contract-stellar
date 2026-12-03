use soroban_sdk::{Address, Map};

use crate::{
    error::EscrowError,
    storage::types::{CrossChainDestination, Escrow},
};

const MAX_DISTRIBUTIONS: u32 = 50;
/// Each cross-chain payout adds an approve and a burn to the transaction.
const MAX_CROSS_CHAIN_PAYOUTS: u32 = 5;

/// A cross-chain payout must name an address the resolver is paying.
#[inline]
pub fn validate_cross_chain_payouts(
    distributions: &Map<Address, i128>,
    cross_chain: &Map<Address, CrossChainDestination>,
) -> Result<(), EscrowError> {
    if cross_chain.len() > MAX_CROSS_CHAIN_PAYOUTS {
        return Err(EscrowError::TooManyCrossChainPayouts);
    }
    for addr in cross_chain.keys().iter() {
        if !distributions.contains_key(addr) {
            return Err(EscrowError::CrossChainPayoutNotInDistributions);
        }
    }
    Ok(())
}

#[inline]
pub fn validate_withdraw_remaining_funds_conditions(
    escrow: &Escrow,
    dispute_resolver: &Address,
    all_processed: bool,
    current_balance: i128,
    total: i128,
    distributions: &Map<Address, i128>,
) -> Result<(), EscrowError> {
    if distributions.len() > MAX_DISTRIBUTIONS {
        return Err(EscrowError::TooManyDistributions);
    }

    if !escrow.roles.dispute_resolvers.contains(dispute_resolver) {
        return Err(EscrowError::OnlyDisputeResolverCanExecuteThisFunction);
    }

    if !escrow.dispute.is_disputed && !escrow.dispute.resolved && !escrow.released {
        return Err(EscrowError::EscrowNotInDispute);
    }

    if !all_processed {
        return Err(EscrowError::EscrowNotFullyProcessed);
    }

    if total <= 0 {
        return Err(EscrowError::TotalAmountCannotBeZero);
    }

    if current_balance < total {
        return Err(EscrowError::InsufficientFundsForResolution);
    }

    if total != current_balance {
        return Err(EscrowError::DistributionsMustEqualEscrowBalance);
    }

    Ok(())
}

#[inline]
pub fn validate_dispute_resolution_conditions(
    escrow: &Escrow,
    dispute_resolver: &Address,
    current_balance: i128,
    total: i128,
    distributions: &Map<Address, i128>,
) -> Result<(), EscrowError> {
    if distributions.len() > MAX_DISTRIBUTIONS {
        return Err(EscrowError::TooManyDistributions);
    }

    if !escrow.roles.dispute_resolvers.contains(dispute_resolver) {
        return Err(EscrowError::OnlyDisputeResolverCanExecuteThisFunction);
    }

    if !escrow.dispute.is_disputed {
        return Err(EscrowError::EscrowNotInDispute);
    }

    if current_balance < total {
        return Err(EscrowError::InsufficientFundsForResolution);
    }

    if total != current_balance {
        return Err(EscrowError::DistributionsMustEqualEscrowBalance);
    }

    if total <= 0 {
        return Err(EscrowError::TotalAmountCannotBeZero);
    }

    Ok(())
}

#[inline]
pub fn validate_dispute_flag_change_conditions(
    escrow: &Escrow,
    signer: &Address,
) -> Result<(), EscrowError> {
    if escrow.released {
        return Err(EscrowError::EscrowAlreadyReleased);
    }

    if escrow.dispute.is_disputed {
        return Err(EscrowError::EscrowAlreadyInDispute);
    }

    if escrow.dispute.resolved {
        return Err(EscrowError::EscrowAlreadyResolved);
    }

    if escrow.roles.dispute_resolvers.contains(signer) {
        return Err(EscrowError::DisputeResolverCannotDisputeTheEscrow);
    }

    let is_authorized = escrow.roles.approvers.contains(signer)
        || escrow.roles.service_providers.contains(signer)
        || signer == &escrow.roles.platform
        || escrow.roles.release_signers.contains(signer)
        || signer == &escrow.roles.receiver;

    if !is_authorized {
        return Err(EscrowError::UnauthorizedToChangeDisputeFlag);
    }

    Ok(())
}
