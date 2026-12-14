#![no_std]
//! Bridle Policy — budget rules for agent payments on Stellar (Soroban).
//!
//! Give the agent a limit, not the keys. The owner funds this contract
//! (escrow) and creates a *mandate*: which agent may spend, on which asset,
//! up to a per-transaction cap and a total cap, only to approved payees,
//! only before an expiry, and only without owner review below a threshold.
//! The agent never holds the funds and cannot spend outside the mandate:
//! every rule is checked on-chain in `propose_payment`, and a violation
//! reverts with a specific error instead of moving money.

use soroban_sdk::{
    contract, contracterror, contractevent, contractimpl, contracttype, token, Address, Env, Vec,
};

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum Error {
    MandateNotFound = 1,
    InvalidCap = 2,
    InvalidExpiry = 3,
    NoPayees = 4,
    TooManyPayees = 5,
    Revoked = 6,
    Expired = 7,
    InvalidAmount = 8,
    OverPerTxCap = 9,
    OverTotalCap = 10,
    PayeeNotAllowed = 11,
    NeedsReview = 12,
    NotOwner = 13,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Mandate {
    pub owner: Address,
    pub agent: Address,
    pub asset: Address,
    pub per_tx_cap: i128,
    pub total_cap: i128,
    pub payees: Vec<Address>,
    pub expiry: u64,
    /// Payments strictly above this amount need a one-time owner approval.
    /// 0 disables review (every payment is auto-approved within caps).
    pub review_threshold: i128,
    pub spent: i128,
    pub revoked: bool,
}

/// A one-time owner approval for a single over-threshold payment.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Approval {
    pub payee: Address,
    pub amount: i128,
}

#[contracttype]
#[derive(Clone)]
enum DataKey {
    NextId,
    Mandate(u64),
    Approval(u64),
}

const MAX_PAYEES: u32 = 20;

#[contractevent]
pub struct MandateCreated {
    #[topic]
    pub mandate_id: u64,
    pub per_tx_cap: i128,
}

#[contractevent]
pub struct PaymentMade {
    #[topic]
    pub mandate_id: u64,
    pub payee: Address,
    pub amount: i128,
}

#[contractevent]
pub struct PaymentApproved {
    #[topic]
    pub mandate_id: u64,
    pub amount: i128,
}

#[contractevent]
pub struct MandateRevoked {
    #[topic]
    pub mandate_id: u64,
}

#[contract]
pub struct BridlePolicy;

#[contractimpl]
impl BridlePolicy {
    /// Owner creates a mandate. Funds are escrowed by transferring the
    /// asset to this contract's address; the mandate bounds how the agent
    /// can draw them down. Returns the mandate id.
    #[allow(clippy::too_many_arguments)]
    pub fn create_mandate(
        env: Env,
        owner: Address,
        agent: Address,
        asset: Address,
        per_tx_cap: i128,
        total_cap: i128,
        payees: Vec<Address>,
        expiry: u64,
        review_threshold: i128,
    ) -> Result<u64, Error> {
        owner.require_auth();
        if per_tx_cap <= 0 || total_cap <= 0 || per_tx_cap > total_cap || review_threshold < 0 {
            return Err(Error::InvalidCap);
        }
        if expiry <= env.ledger().timestamp() {
            return Err(Error::InvalidExpiry);
        }
        if payees.is_empty() {
            return Err(Error::NoPayees);
        }
        if payees.len() > MAX_PAYEES {
            return Err(Error::TooManyPayees);
        }

        let id: u64 = env.storage().instance().get(&DataKey::NextId).unwrap_or(0);
        let mandate = Mandate {
            owner,
            agent,
            asset,
            per_tx_cap,
            total_cap,
            payees,
            expiry,
            review_threshold,
            spent: 0,
            revoked: false,
        };
        env.storage().instance().set(&DataKey::Mandate(id), &mandate);
        env.storage().instance().set(&DataKey::NextId, &(id + 1));
        MandateCreated { mandate_id: id, per_tx_cap: mandate.per_tx_cap }.publish(&env);
        Ok(id)
    }

    /// Agent proposes a payment. Every mandate rule is checked on-chain;
    /// any violation reverts and no funds move. On success the escrowed
    /// asset is transferred to the payee and `spent` is incremented.
    pub fn propose_payment(
        env: Env,
        mandate_id: u64,
        payee: Address,
        amount: i128,
    ) -> Result<i128, Error> {
        let mut mandate = Self::load(&env, mandate_id)?;
        mandate.agent.require_auth();

        if mandate.revoked {
            return Err(Error::Revoked);
        }
        if env.ledger().timestamp() >= mandate.expiry {
            return Err(Error::Expired);
        }
        if amount <= 0 {
            return Err(Error::InvalidAmount);
        }
        if amount > mandate.per_tx_cap {
            return Err(Error::OverPerTxCap);
        }
        if mandate.spent.checked_add(amount).ok_or(Error::OverTotalCap)? > mandate.total_cap {
            return Err(Error::OverTotalCap);
        }
        if !mandate.payees.contains(&payee) {
            return Err(Error::PayeeNotAllowed);
        }
        if mandate.review_threshold > 0 && amount > mandate.review_threshold {
            // Over-threshold payments need a matching one-time owner
            // approval, consumed on use so it cannot be replayed.
            let approval: Option<Approval> =
                env.storage().instance().get(&DataKey::Approval(mandate_id));
            match approval {
                Some(a) if a.payee == payee && a.amount == amount => {
                    env.storage().instance().remove(&DataKey::Approval(mandate_id));
                }
                _ => return Err(Error::NeedsReview),
            }
        }

        mandate.spent += amount;
        env.storage()
            .instance()
            .set(&DataKey::Mandate(mandate_id), &mandate);

        token::Client::new(&env, &mandate.asset).transfer(
            &env.current_contract_address(),
            &payee,
            &amount,
        );
        PaymentMade { mandate_id, payee, amount }.publish(&env);
        Ok(mandate.spent)
    }

    /// Owner pre-approves one specific over-threshold payment (exact payee
    /// and amount, single use).
    pub fn approve_payment(
        env: Env,
        mandate_id: u64,
        payee: Address,
        amount: i128,
    ) -> Result<(), Error> {
        let mandate = Self::load(&env, mandate_id)?;
        mandate.owner.require_auth();
        if amount <= 0 {
            return Err(Error::InvalidAmount);
        }
        env.storage().instance().set(
            &DataKey::Approval(mandate_id),
            &Approval { payee, amount },
        );
        PaymentApproved { mandate_id, amount }.publish(&env);
        Ok(())
    }

    /// Owner revokes the mandate. All further agent payments revert.
    pub fn revoke(env: Env, mandate_id: u64) -> Result<(), Error> {
        let mut mandate = Self::load(&env, mandate_id)?;
        mandate.owner.require_auth();
        mandate.revoked = true;
        env.storage()
            .instance()
            .set(&DataKey::Mandate(mandate_id), &mandate);
        env.storage()
            .instance()
            .remove(&DataKey::Approval(mandate_id));
        MandateRevoked { mandate_id }.publish(&env);
        Ok(())
    }

    /// Owner withdraws unspent escrowed funds for a mandate's asset.
    /// (Escrow is pooled per asset in this MVP; the amount is bounded by
    /// the mandate's unspent total cap.)
    pub fn withdraw_unspent(env: Env, mandate_id: u64, amount: i128) -> Result<(), Error> {
        let mandate = Self::load(&env, mandate_id)?;
        mandate.owner.require_auth();
        if amount <= 0 || amount > mandate.total_cap - mandate.spent {
            return Err(Error::InvalidAmount);
        }
        token::Client::new(&env, &mandate.asset).transfer(
            &env.current_contract_address(),
            &mandate.owner,
            &amount,
        );
        Ok(())
    }

    pub fn get_mandate(env: Env, mandate_id: u64) -> Result<Mandate, Error> {
        Self::load(&env, mandate_id)
    }

    pub fn remaining(env: Env, mandate_id: u64) -> Result<i128, Error> {
        let mandate = Self::load(&env, mandate_id)?;
        Ok(mandate.total_cap - mandate.spent)
    }

    fn load(env: &Env, mandate_id: u64) -> Result<Mandate, Error> {
        env.storage()
            .instance()
            .get(&DataKey::Mandate(mandate_id))
            .ok_or(Error::MandateNotFound)
    }
}

#[cfg(test)]
mod test;
