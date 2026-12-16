#![no_std]
//! Bridle Policy — budget rules for agent payments on Stellar (Soroban).
//!
//! Give the agent a limit, not the keys. The owner creates a *mandate* and
//! funds it with `deposit` (escrow held per mandate): which agent may spend, on which asset,
//! up to a per-transaction cap and a total cap, only to approved payees,
//! only before an expiry, and only without owner review below a threshold.
//! The agent never holds the funds and cannot spend outside the mandate:
//! every rule is checked on-chain in `propose_payment`, and a violation
//! reverts with a specific error instead of moving money.
//!
//! Escrow is segregated per mandate: `deposit` moves the owner's tokens in
//! and credits that mandate's `escrow`; payments and `withdraw_unspent`
//! only ever draw from that mandate's own `escrow`. Tokens sent to the
//! contract any other way are not credited to any mandate.
//!
//! Operator controls (admin set at deploy): `pause` stops new rules,
//! deposits, approvals and agent payments; `revoke` and `withdraw_unspent`
//! always keep working, so owners can get their money out while paused.
//! `upgrade` swaps the code in place, so the contract id and every rule
//! stay the same. Admin hand-over is two-step (`propose_admin`, then the
//! new admin calls `accept_admin`).
//!
//! Fees: the admin can set a protocol fee in basis points (at most 1%) and
//! where it goes. Each rule keeps the fee rate it was created with, so a
//! later change never alters the cost of an existing rule. The fee is paid
//! from the rule's escrow on top of the payment and does not count toward
//! the rule's caps. The default is no fee.
//!
//! Watchers: the owner can name up to 5 watcher accounts and a hold time.
//! A watcher can `freeze` the rule, which stops agent payments until the
//! hold time passes or the owner calls `unfreeze`. A watcher can never
//! move money, change caps, or extend a freeze past one hold time from now.

use soroban_sdk::{
    contract, contracterror, contractevent, contractimpl, contracttype, token, Address, BytesN, Env,
    Vec,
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
    /// The mandate's own escrow does not cover the payment/withdrawal.
    InsufficientEscrow = 14,
    /// The operator paused the contract. Revoke and withdraw still work.
    Paused = 15,
    /// `accept_admin` was called with no hand-over in progress.
    NoPendingAdmin = 16,
    /// A watcher froze this rule; agent payments wait until it ends.
    Frozen = 17,
    /// Only one of the rule's watchers can freeze it.
    NotWatcher = 18,
    /// Fee above 1%, or a fee with no fee account.
    InvalidFee = 19,
    /// More than 5 watchers, or a hold time outside 1 minute to 7 days.
    InvalidWatchers = 20,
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
    /// Tokens escrowed for this mandate only (deposits minus payments and
    /// withdrawals). Never shared with other mandates.
    pub escrow: i128,
    /// Protocol fee rate (basis points) fixed when the rule was created.
    pub fee_bps: u32,
    /// Accounts that may freeze the rule. Empty means no watchers.
    pub watchers: Vec<Address>,
    /// How long one freeze lasts, in seconds.
    pub hold_secs: u64,
    /// Agent payments are refused until this timestamp. 0 = not frozen.
    pub frozen_until: u64,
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
    Admin,
    PendingAdmin,
    Paused,
    FeeBps,
    FeeTo,
}

const MAX_FEE_BPS: u32 = 100;
const MAX_WATCHERS: u32 = 5;
const MIN_HOLD_SECS: u64 = 60;
const MAX_HOLD_SECS: u64 = 7 * 24 * 60 * 60;

/// Bumped with each deployed code change, so callers can tell versions apart.
const VERSION: u32 = 2;

const MAX_PAYEES: u32 = 20;

/// ~5s ledgers: keep entries alive for ~30 days, bump when under ~7 days.
const DAY_IN_LEDGERS: u32 = 17_280;
const TTL_THRESHOLD: u32 = 7 * DAY_IN_LEDGERS;
const TTL_EXTEND_TO: u32 = 30 * DAY_IN_LEDGERS;

#[contractevent]
pub struct MandateCreated {
    #[topic]
    pub mandate_id: u64,
    pub per_tx_cap: i128,
    pub owner: Address,
    pub agent: Address,
}

#[contractevent]
pub struct PaymentMade {
    #[topic]
    pub mandate_id: u64,
    pub payee: Address,
    pub amount: i128,
    pub fee: i128,
}

#[contractevent]
pub struct RuleFrozen {
    #[topic]
    pub mandate_id: u64,
    pub watcher: Address,
    pub until: u64,
}

#[contractevent]
pub struct RuleUnfrozen {
    #[topic]
    pub mandate_id: u64,
}

#[contractevent]
pub struct WatchersSet {
    #[topic]
    pub mandate_id: u64,
    pub watchers: Vec<Address>,
    pub hold_secs: u64,
}

#[contractevent]
pub struct FeeSet {
    pub fee_bps: u32,
    pub fee_to: Address,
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

#[contractevent]
pub struct Deposited {
    #[topic]
    pub mandate_id: u64,
    pub amount: i128,
    pub escrow: i128,
}

#[contractevent]
pub struct Withdrawn {
    #[topic]
    pub mandate_id: u64,
    pub amount: i128,
    pub escrow: i128,
}

#[contractevent]
pub struct ContractPaused {
    pub paused: bool,
}

#[contractevent]
pub struct ContractUpgraded {
    pub wasm_hash: BytesN<32>,
}

#[contractevent]
pub struct AdminChanged {
    pub admin: Address,
}

#[contract]
pub struct BridlePolicy;

#[contractimpl]
impl BridlePolicy {
    /// Runs once at deploy: records the operator (admin) account.
    pub fn __constructor(env: Env, admin: Address) {
        env.storage().instance().set(&DataKey::Admin, &admin);
        Self::bump_instance(&env);
    }

    pub fn version() -> u32 {
        VERSION
    }

    pub fn admin(env: Env) -> Address {
        Self::admin_of(&env)
    }

    pub fn is_paused(env: Env) -> bool {
        env.storage().instance().get(&DataKey::Paused).unwrap_or(false)
    }

    /// Admin stops new rules, deposits, approvals and agent payments.
    /// Owners can still revoke and withdraw.
    pub fn pause(env: Env) {
        Self::admin_of(&env).require_auth();
        env.storage().instance().set(&DataKey::Paused, &true);
        Self::bump_instance(&env);
        ContractPaused { paused: true }.publish(&env);
    }

    pub fn unpause(env: Env) {
        Self::admin_of(&env).require_auth();
        env.storage().instance().set(&DataKey::Paused, &false);
        Self::bump_instance(&env);
        ContractPaused { paused: false }.publish(&env);
    }

    /// Admin replaces the contract code with an uploaded wasm. The id,
    /// rules and escrow balances are kept.
    pub fn upgrade(env: Env, wasm_hash: BytesN<32>) {
        Self::admin_of(&env).require_auth();
        env.deployer().update_current_contract_wasm(wasm_hash.clone());
        ContractUpgraded { wasm_hash }.publish(&env);
    }

    /// Admin sets the fee for rules created from now on (at most 1%) and
    /// the account fees are paid to. Existing rules keep their own rate.
    pub fn set_fee(env: Env, fee_bps: u32, fee_to: Address) -> Result<(), Error> {
        Self::admin_of(&env).require_auth();
        if fee_bps > MAX_FEE_BPS {
            return Err(Error::InvalidFee);
        }
        env.storage().instance().set(&DataKey::FeeBps, &fee_bps);
        env.storage().instance().set(&DataKey::FeeTo, &fee_to);
        Self::bump_instance(&env);
        FeeSet { fee_bps, fee_to }.publish(&env);
        Ok(())
    }

    /// Current fee rate for new rules, and where fees go (None = no fee account yet).
    pub fn fee_config(env: Env) -> (u32, Option<Address>) {
        (
            env.storage().instance().get(&DataKey::FeeBps).unwrap_or(0),
            env.storage().instance().get(&DataKey::FeeTo),
        )
    }

    /// Owner names up to 5 watchers and how long one freeze lasts. An empty
    /// list removes all watchers. Replaces any earlier list.
    pub fn set_watchers(
        env: Env,
        mandate_id: u64,
        watchers: Vec<Address>,
        hold_secs: u64,
    ) -> Result<(), Error> {
        let mut mandate = Self::load(&env, mandate_id)?;
        mandate.owner.require_auth();
        if mandate.revoked {
            return Err(Error::Revoked);
        }
        if watchers.len() > MAX_WATCHERS
            || (!watchers.is_empty() && !(MIN_HOLD_SECS..=MAX_HOLD_SECS).contains(&hold_secs))
        {
            return Err(Error::InvalidWatchers);
        }
        mandate.hold_secs = if watchers.is_empty() { 0 } else { hold_secs };
        mandate.watchers = watchers.clone();
        Self::save(&env, mandate_id, &mandate);
        WatchersSet { mandate_id, watchers, hold_secs: mandate.hold_secs }.publish(&env);
        Ok(())
    }

    /// A watcher stops agent payments on this rule for one hold time from
    /// now. Calling again while frozen restarts the hold from now; it can
    /// never reach further than one hold time ahead.
    pub fn freeze(env: Env, mandate_id: u64, watcher: Address) -> Result<u64, Error> {
        watcher.require_auth();
        let mut mandate = Self::load(&env, mandate_id)?;
        if !mandate.watchers.contains(&watcher) {
            return Err(Error::NotWatcher);
        }
        if mandate.revoked {
            return Err(Error::Revoked);
        }
        let until = env.ledger().timestamp().saturating_add(mandate.hold_secs);
        if until > mandate.frozen_until {
            mandate.frozen_until = until;
        }
        Self::save(&env, mandate_id, &mandate);
        RuleFrozen { mandate_id, watcher, until: mandate.frozen_until }.publish(&env);
        Ok(mandate.frozen_until)
    }

    /// Owner lifts a freeze early.
    pub fn unfreeze(env: Env, mandate_id: u64) -> Result<(), Error> {
        let mut mandate = Self::load(&env, mandate_id)?;
        mandate.owner.require_auth();
        mandate.frozen_until = 0;
        Self::save(&env, mandate_id, &mandate);
        RuleUnfrozen { mandate_id }.publish(&env);
        Ok(())
    }

    /// Step one of an admin hand-over. Nothing changes until `accept_admin`.
    pub fn propose_admin(env: Env, new_admin: Address) {
        Self::admin_of(&env).require_auth();
        env.storage().instance().set(&DataKey::PendingAdmin, &new_admin);
        Self::bump_instance(&env);
    }

    /// Step two: the proposed account signs to take over.
    pub fn accept_admin(env: Env) -> Result<(), Error> {
        let pending: Address = env
            .storage()
            .instance()
            .get(&DataKey::PendingAdmin)
            .ok_or(Error::NoPendingAdmin)?;
        pending.require_auth();
        env.storage().instance().set(&DataKey::Admin, &pending);
        env.storage().instance().remove(&DataKey::PendingAdmin);
        Self::bump_instance(&env);
        AdminChanged { admin: pending }.publish(&env);
        Ok(())
    }

    /// Owner creates a mandate with an empty escrow. Fund it with
    /// `deposit`; the mandate bounds how the agent can draw that escrow
    /// down. Returns the mandate id.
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
        Self::require_not_paused(&env)?;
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
            escrow: 0,
            fee_bps: env.storage().instance().get(&DataKey::FeeBps).unwrap_or(0),
            watchers: Vec::new(&env),
            hold_secs: 0,
            frozen_until: 0,
        };
        Self::save(&env, id, &mandate);
        env.storage().instance().set(&DataKey::NextId, &(id + 1));
        Self::bump_instance(&env);
        MandateCreated {
            mandate_id: id,
            per_tx_cap: mandate.per_tx_cap,
            owner: mandate.owner.clone(),
            agent: mandate.agent.clone(),
        }
        .publish(&env);
        Ok(id)
    }

    /// Owner moves `amount` of the mandate's asset from their account into
    /// this mandate's escrow. Returns the mandate's new escrow balance.
    pub fn deposit(env: Env, mandate_id: u64, amount: i128) -> Result<i128, Error> {
        let mut mandate = Self::load(&env, mandate_id)?;
        mandate.owner.require_auth();
        Self::require_not_paused(&env)?;
        if mandate.revoked {
            return Err(Error::Revoked);
        }
        // An expired rule can never pay out, so new money would only sit there.
        if env.ledger().timestamp() >= mandate.expiry {
            return Err(Error::Expired);
        }
        if amount <= 0 {
            return Err(Error::InvalidAmount);
        }
        mandate.escrow = mandate
            .escrow
            .checked_add(amount)
            .ok_or(Error::InvalidAmount)?;
        Self::save(&env, mandate_id, &mandate);
        token::Client::new(&env, &mandate.asset).transfer(
            &mandate.owner,
            &env.current_contract_address(),
            &amount,
        );
        Deposited { mandate_id, amount, escrow: mandate.escrow }.publish(&env);
        Ok(mandate.escrow)
    }

    /// Agent proposes a payment. Every mandate rule is checked on-chain;
    /// any violation reverts and no funds move. On success the asset is
    /// paid out of this mandate's own escrow and `spent` is incremented.
    pub fn propose_payment(
        env: Env,
        mandate_id: u64,
        payee: Address,
        amount: i128,
    ) -> Result<i128, Error> {
        let mut mandate = Self::load(&env, mandate_id)?;
        mandate.agent.require_auth();
        Self::require_not_paused(&env)?;

        if mandate.revoked {
            return Err(Error::Revoked);
        }
        if env.ledger().timestamp() >= mandate.expiry {
            return Err(Error::Expired);
        }
        if env.ledger().timestamp() < mandate.frozen_until {
            return Err(Error::Frozen);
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
                env.storage().persistent().get(&DataKey::Approval(mandate_id));
            match approval {
                Some(a) if a.payee == payee && a.amount == amount => {
                    env.storage().persistent().remove(&DataKey::Approval(mandate_id));
                }
                _ => return Err(Error::NeedsReview),
            }
        }
        // Rounds down; amount <= per_tx_cap, so this cannot overflow i128.
        let fee = amount * mandate.fee_bps as i128 / 10_000;
        let fee_to: Option<Address> = if fee > 0 {
            env.storage().instance().get(&DataKey::FeeTo)
        } else {
            None
        };
        // No fee account set: no fee is taken.
        let fee = if fee_to.is_some() { fee } else { 0 };
        if amount + fee > mandate.escrow {
            return Err(Error::InsufficientEscrow);
        }

        mandate.spent += amount;
        mandate.escrow -= amount + fee;
        Self::save(&env, mandate_id, &mandate);

        let token = token::Client::new(&env, &mandate.asset);
        token.transfer(&env.current_contract_address(), &payee, &amount);
        if let Some(to) = fee_to {
            token.transfer(&env.current_contract_address(), &to, &fee);
        }
        PaymentMade { mandate_id, payee, amount, fee }.publish(&env);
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
        Self::require_not_paused(&env)?;
        if mandate.revoked {
            return Err(Error::Revoked);
        }
        if amount <= 0 {
            return Err(Error::InvalidAmount);
        }
        let key = DataKey::Approval(mandate_id);
        env.storage()
            .persistent()
            .set(&key, &Approval { payee, amount });
        env.storage()
            .persistent()
            .extend_ttl(&key, TTL_THRESHOLD, TTL_EXTEND_TO);
        PaymentApproved { mandate_id, amount }.publish(&env);
        Ok(())
    }

    /// Owner revokes the mandate. All further agent payments revert.
    pub fn revoke(env: Env, mandate_id: u64) -> Result<(), Error> {
        let mut mandate = Self::load(&env, mandate_id)?;
        mandate.owner.require_auth();
        mandate.revoked = true;
        Self::save(&env, mandate_id, &mandate);
        env.storage()
            .persistent()
            .remove(&DataKey::Approval(mandate_id));
        MandateRevoked { mandate_id }.publish(&env);
        Ok(())
    }

    /// Owner withdraws from this mandate's own escrow (any time, including
    /// after revoke or expiry). Bounded by and debited from the mandate's
    /// escrow, so it can never reach funds deposited for another mandate.
    /// Returns the mandate's remaining escrow.
    pub fn withdraw_unspent(env: Env, mandate_id: u64, amount: i128) -> Result<i128, Error> {
        let mut mandate = Self::load(&env, mandate_id)?;
        mandate.owner.require_auth();
        if amount <= 0 {
            return Err(Error::InvalidAmount);
        }
        if amount > mandate.escrow {
            return Err(Error::InsufficientEscrow);
        }
        mandate.escrow -= amount;
        Self::save(&env, mandate_id, &mandate);
        token::Client::new(&env, &mandate.asset).transfer(
            &env.current_contract_address(),
            &mandate.owner,
            &amount,
        );
        Withdrawn { mandate_id, amount, escrow: mandate.escrow }.publish(&env);
        Ok(mandate.escrow)
    }

    pub fn get_mandate(env: Env, mandate_id: u64) -> Result<Mandate, Error> {
        Self::load(&env, mandate_id)
    }

    pub fn remaining(env: Env, mandate_id: u64) -> Result<i128, Error> {
        let mandate = Self::load(&env, mandate_id)?;
        Ok(mandate.total_cap - mandate.spent)
    }

    /// Funds escrowed for this mandate and not yet paid or withdrawn.
    pub fn escrow(env: Env, mandate_id: u64) -> Result<i128, Error> {
        Ok(Self::load(&env, mandate_id)?.escrow)
    }

    fn load(env: &Env, mandate_id: u64) -> Result<Mandate, Error> {
        let key = DataKey::Mandate(mandate_id);
        let mandate: Mandate = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(Error::MandateNotFound)?;
        env.storage()
            .persistent()
            .extend_ttl(&key, TTL_THRESHOLD, TTL_EXTEND_TO);
        Self::bump_instance(env);
        Ok(mandate)
    }

    /// Mandates live in persistent storage (one entry each), so the
    /// contract instance does not grow with every mandate.
    fn save(env: &Env, mandate_id: u64, mandate: &Mandate) {
        let key = DataKey::Mandate(mandate_id);
        env.storage().persistent().set(&key, mandate);
        env.storage()
            .persistent()
            .extend_ttl(&key, TTL_THRESHOLD, TTL_EXTEND_TO);
    }

    fn admin_of(env: &Env) -> Address {
        env.storage()
            .instance()
            .get(&DataKey::Admin)
            .expect("admin is set at deploy")
    }

    fn require_not_paused(env: &Env) -> Result<(), Error> {
        if env.storage().instance().get(&DataKey::Paused).unwrap_or(false) {
            return Err(Error::Paused);
        }
        Ok(())
    }

    fn bump_instance(env: &Env) {
        env.storage()
            .instance()
            .extend_ttl(TTL_THRESHOLD, TTL_EXTEND_TO);
    }
}

#[cfg(test)]
mod test;
