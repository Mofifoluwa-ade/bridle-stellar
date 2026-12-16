use super::*;
use soroban_sdk::testutils::{Address as _, Ledger as _};
use soroban_sdk::{token, Address, Env, Vec};

struct Fixture {
    env: Env,
    client: BridlePolicyClient<'static>,
    token: Address,
    owner: Address,
    agent: Address,
    payee: Address,
    stranger: Address,
    admin: Address,
    mandate_id: u64,
}

/// per_tx_cap 100, total_cap 250, review_threshold 60, expiry now+3600.
/// Owner is minted 1_000 and deposits 250 into the mandate's escrow.
fn setup() -> Fixture {
    let env = Env::default();
    env.mock_all_auths();
    env.ledger().set_timestamp(1_700_000_000);

    let owner = Address::generate(&env);
    let agent = Address::generate(&env);
    let payee = Address::generate(&env);
    let stranger = Address::generate(&env);

    let sac = env.register_stellar_asset_contract_v2(owner.clone());
    let token = sac.address();
    let admin = Address::generate(&env);
    let contract_id = env.register(BridlePolicy, (admin.clone(),));
    let client = BridlePolicyClient::new(&env, &contract_id);

    token::StellarAssetClient::new(&env, &token).mint(&owner, &1_000);

    let mandate_id = client.create_mandate(
        &owner,
        &agent,
        &token,
        &100,
        &250,
        &Vec::from_array(&env, [payee.clone()]),
        &(1_700_000_000 + 3_600),
        &60,
    );
    client.deposit(&mandate_id, &250);

    Fixture {
        env,
        client,
        token,
        owner,
        agent,
        payee,
        stranger,
        admin,
        mandate_id,
    }
}

fn balance(f: &Fixture, who: &Address) -> i128 {
    token::Client::new(&f.env, &f.token).balance(who)
}

#[test]
fn payment_within_mandate_succeeds_and_tracks_spent() {
    let f = setup();
    let spent = f.client.propose_payment(&f.mandate_id, &f.payee, &40);
    assert_eq!(spent, 40);
    assert_eq!(balance(&f, &f.payee), 40);
    assert_eq!(f.client.remaining(&f.mandate_id), 210);
    let m = f.client.get_mandate(&f.mandate_id);
    assert_eq!(m.spent, 40);
    assert_eq!(m.owner, f.owner);
    assert_eq!(m.agent, f.agent);
}

#[test]
fn over_per_tx_cap_is_blocked() {
    let f = setup();
    let err = f
        .client
        .try_propose_payment(&f.mandate_id, &f.payee, &101)
        .unwrap_err()
        .unwrap();
    assert_eq!(err, Error::OverPerTxCap);
    assert_eq!(balance(&f, &f.payee), 0);
}

#[test]
fn over_total_cap_is_blocked_after_spending() {
    let f = setup();
    // 60 + 60 + 60 + 60 = 240 spent (each at threshold, no review needed)
    for _ in 0..4 {
        f.client.propose_payment(&f.mandate_id, &f.payee, &60);
    }
    assert_eq!(f.client.remaining(&f.mandate_id), 10);
    let err = f
        .client
        .try_propose_payment(&f.mandate_id, &f.payee, &11)
        .unwrap_err()
        .unwrap();
    assert_eq!(err, Error::OverTotalCap);
    // Exactly the remainder still works.
    f.client.propose_payment(&f.mandate_id, &f.payee, &10);
    assert_eq!(f.client.remaining(&f.mandate_id), 0);
}

#[test]
fn unapproved_payee_is_blocked() {
    let f = setup();
    let err = f
        .client
        .try_propose_payment(&f.mandate_id, &f.stranger, &10)
        .unwrap_err()
        .unwrap();
    assert_eq!(err, Error::PayeeNotAllowed);
    assert_eq!(balance(&f, &f.stranger), 0);
}

#[test]
fn expired_mandate_is_blocked() {
    let f = setup();
    f.env.ledger().set_timestamp(1_700_000_000 + 3_600);
    let err = f
        .client
        .try_propose_payment(&f.mandate_id, &f.payee, &10)
        .unwrap_err()
        .unwrap();
    assert_eq!(err, Error::Expired);
}

#[test]
fn revoked_mandate_is_blocked() {
    let f = setup();
    f.client.propose_payment(&f.mandate_id, &f.payee, &10);
    f.client.revoke(&f.mandate_id);
    let err = f
        .client
        .try_propose_payment(&f.mandate_id, &f.payee, &10)
        .unwrap_err()
        .unwrap();
    assert_eq!(err, Error::Revoked);
    assert_eq!(balance(&f, &f.payee), 10);
}

#[test]
fn over_threshold_needs_owner_approval_single_use() {
    let f = setup();
    // 80 > threshold 60, within per-tx cap 100: blocked without approval.
    let err = f
        .client
        .try_propose_payment(&f.mandate_id, &f.payee, &80)
        .unwrap_err()
        .unwrap();
    assert_eq!(err, Error::NeedsReview);

    // Approval for a different amount does not unlock it.
    f.client.approve_payment(&f.mandate_id, &f.payee, &79);
    let err = f
        .client
        .try_propose_payment(&f.mandate_id, &f.payee, &80)
        .unwrap_err()
        .unwrap();
    assert_eq!(err, Error::NeedsReview);

    // Exact approval unlocks exactly one payment.
    f.client.approve_payment(&f.mandate_id, &f.payee, &80);
    f.client.propose_payment(&f.mandate_id, &f.payee, &80);
    let err = f
        .client
        .try_propose_payment(&f.mandate_id, &f.payee, &80)
        .unwrap_err()
        .unwrap();
    assert_eq!(err, Error::NeedsReview);
    assert_eq!(balance(&f, &f.payee), 80);
}

#[test]
fn invalid_mandate_params_rejected() {
    let f = setup();
    let expiry = 1_700_000_000 + 3_600;
    // per-tx cap above total cap
    assert_eq!(
        f.client
            .try_create_mandate(
                &f.owner,
                &f.agent,
                &f.token,
                &300,
                &250,
                &Vec::from_array(&f.env, [f.payee.clone()]),
                &expiry,
                &0
            )
            .unwrap_err()
            .unwrap(),
        Error::InvalidCap
    );
    // expiry in the past
    assert_eq!(
        f.client
            .try_create_mandate(
                &f.owner,
                &f.agent,
                &f.token,
                &10,
                &250,
                &Vec::from_array(&f.env, [f.payee.clone()]),
                &1_699_999_999,
                &0
            )
            .unwrap_err()
            .unwrap(),
        Error::InvalidExpiry
    );
    // no payees
    assert_eq!(
        f.client
            .try_create_mandate(
                &f.owner,
                &f.agent,
                &f.token,
                &10,
                &250,
                &Vec::new(&f.env),
                &expiry,
                &0
            )
            .unwrap_err()
            .unwrap(),
        Error::NoPayees
    );
}

#[test]
fn zero_and_negative_amounts_blocked_and_unknown_mandate() {
    let f = setup();
    assert_eq!(
        f.client
            .try_propose_payment(&f.mandate_id, &f.payee, &0)
            .unwrap_err()
            .unwrap(),
        Error::InvalidAmount
    );
    assert_eq!(
        f.client
            .try_propose_payment(&f.mandate_id, &f.payee, &-5)
            .unwrap_err()
            .unwrap(),
        Error::InvalidAmount
    );
    assert_eq!(
        f.client
            .try_propose_payment(&999, &f.payee, &10)
            .unwrap_err()
            .unwrap(),
        Error::MandateNotFound
    );
}

#[test]
fn owner_can_withdraw_unspent_only() {
    let f = setup();
    f.client.propose_payment(&f.mandate_id, &f.payee, &50);
    // escrow = 250 - 50 = 200; asking for more fails
    assert_eq!(
        f.client
            .try_withdraw_unspent(&f.mandate_id, &201)
            .unwrap_err()
            .unwrap(),
        Error::InsufficientEscrow
    );
    assert_eq!(f.client.withdraw_unspent(&f.mandate_id, &200), 0);
    // 1_000 minted - 250 deposited + 200 withdrawn
    assert_eq!(balance(&f, &f.owner), 950);
    assert_eq!(f.client.escrow(&f.mandate_id), 0);
}

// ---- Escrow segregation (regressions for the pooled-escrow drain) ----

fn mandate_for(f: &Fixture, owner: &Address, agent: &Address, payee: &Address, cap: i128) -> u64 {
    f.client.create_mandate(
        owner,
        agent,
        &f.token,
        &cap,
        &cap,
        &Vec::from_array(&f.env, [payee.clone()]),
        &(1_700_000_000 + 3_600),
        &0,
    )
}

#[test]
fn deposit_moves_owner_funds_into_that_mandate_only() {
    let f = setup();
    assert_eq!(balance(&f, &f.owner), 750);
    assert_eq!(balance(&f, &f.client.address), 250);
    assert_eq!(f.client.escrow(&f.mandate_id), 250);
    assert_eq!(f.client.get_mandate(&f.mandate_id).escrow, 250);
    assert_eq!(f.client.deposit(&f.mandate_id, &100), 350);
    assert_eq!(balance(&f, &f.owner), 650);
    assert_eq!(
        f.client.try_deposit(&f.mandate_id, &0).unwrap_err().unwrap(),
        Error::InvalidAmount
    );
}

#[test]
fn deposit_requires_owner_auth() {
    let f = setup();
    f.client.deposit(&f.mandate_id, &10);
    let auths = f.env.auths();
    assert_eq!(auths.len(), 1);
    assert_eq!(auths[0].0, f.owner);
}

#[test]
fn stranger_cannot_withdraw_another_mandates_escrow() {
    let f = setup();
    let attacker_agent = Address::generate(&f.env);
    let id = mandate_for(&f, &f.stranger, &attacker_agent, &f.stranger, 1_000);
    assert_eq!(
        f.client.try_withdraw_unspent(&id, &250).unwrap_err().unwrap(),
        Error::InsufficientEscrow
    );
    assert_eq!(balance(&f, &f.stranger), 0);
    // Victim's mandate still fully funded and payable.
    assert_eq!(f.client.escrow(&f.mandate_id), 250);
    f.client.propose_payment(&f.mandate_id, &f.payee, &50);
    assert_eq!(balance(&f, &f.payee), 50);
}

#[test]
fn stranger_agent_cannot_pay_out_of_another_mandates_escrow() {
    let f = setup();
    let attacker_agent = Address::generate(&f.env);
    let id = mandate_for(&f, &f.stranger, &attacker_agent, &f.stranger, 1_000);
    assert_eq!(
        f.client.try_propose_payment(&id, &f.stranger, &250).unwrap_err().unwrap(),
        Error::InsufficientEscrow
    );
    assert_eq!(balance(&f, &f.stranger), 0);
    assert_eq!(balance(&f, &f.client.address), 250);
}

#[test]
fn withdraw_is_debited_and_not_repeatable() {
    let f = setup();
    f.client.withdraw_unspent(&f.mandate_id, &250);
    assert_eq!(
        f.client.try_withdraw_unspent(&f.mandate_id, &250).unwrap_err().unwrap(),
        Error::InsufficientEscrow
    );
    assert_eq!(balance(&f, &f.owner), 1_000);
    assert_eq!(balance(&f, &f.client.address), 0);
}

#[test]
fn payment_needs_escrow_even_within_caps() {
    let f = setup();
    f.client.withdraw_unspent(&f.mandate_id, &220); // escrow 30
    assert_eq!(
        f.client.try_propose_payment(&f.mandate_id, &f.payee, &40).unwrap_err().unwrap(),
        Error::InsufficientEscrow
    );
    f.client.deposit(&f.mandate_id, &10); // escrow 40
    f.client.propose_payment(&f.mandate_id, &f.payee, &40);
    assert_eq!(f.client.escrow(&f.mandate_id), 0);
    assert_eq!(f.client.get_mandate(&f.mandate_id).spent, 40);
}

#[test]
fn two_mandates_are_isolated() {
    let f = setup();
    let owner_b = Address::generate(&f.env);
    let agent_b = Address::generate(&f.env);
    token::StellarAssetClient::new(&f.env, &f.token).mint(&owner_b, &100);
    let b = mandate_for(&f, &owner_b, &agent_b, &f.payee, 500);
    f.client.deposit(&b, &100);
    f.client.propose_payment(&b, &f.payee, &100);
    assert_eq!(
        f.client.try_propose_payment(&b, &f.payee, &1).unwrap_err().unwrap(),
        Error::InsufficientEscrow
    );
    // A's escrow untouched by B's spending.
    assert_eq!(f.client.escrow(&f.mandate_id), 250);
}

#[test]
fn tokens_sent_directly_are_not_credited_to_any_mandate() {
    let f = setup();
    let attacker_agent = Address::generate(&f.env);
    let id = mandate_for(&f, &f.stranger, &attacker_agent, &f.stranger, 1_000);
    token::StellarAssetClient::new(&f.env, &f.token).mint(&f.client.address, &500);
    assert_eq!(f.client.escrow(&id), 0);
    assert_eq!(
        f.client.try_withdraw_unspent(&id, &1).unwrap_err().unwrap(),
        Error::InsufficientEscrow
    );
}

#[test]
fn revoked_mandate_refunds_but_takes_no_deposits_or_approvals() {
    let f = setup();
    f.client.revoke(&f.mandate_id);
    assert_eq!(
        f.client.try_deposit(&f.mandate_id, &10).unwrap_err().unwrap(),
        Error::Revoked
    );
    assert_eq!(
        f.client
            .try_approve_payment(&f.mandate_id, &f.payee, &80)
            .unwrap_err()
            .unwrap(),
        Error::Revoked
    );
    f.client.withdraw_unspent(&f.mandate_id, &250);
    assert_eq!(balance(&f, &f.owner), 1_000);
}

#[test]
fn expired_mandate_owner_can_still_withdraw() {
    let f = setup();
    f.env.ledger().set_timestamp(1_700_000_000 + 10_000);
    f.client.withdraw_unspent(&f.mandate_id, &250);
    assert_eq!(balance(&f, &f.owner), 1_000);
}

// ---- operator controls -------------------------------------------------

#[test]
fn admin_and_version_are_set_at_deploy() {
    let f = setup();
    assert_eq!(f.client.admin(), f.admin);
    assert_eq!(f.client.version(), 2);
    assert!(!f.client.is_paused());
}

#[test]
fn pause_blocks_new_activity_but_owners_can_still_exit() {
    let f = setup();
    f.client.pause();
    assert!(f.client.is_paused());

    assert_eq!(f.client.try_propose_payment(&f.mandate_id, &f.payee, &10), Err(Ok(Error::Paused)));
    assert_eq!(f.client.try_deposit(&f.mandate_id, &10), Err(Ok(Error::Paused)));
    assert_eq!(f.client.try_approve_payment(&f.mandate_id, &f.payee, &80), Err(Ok(Error::Paused)));
    assert_eq!(
        f.client.try_create_mandate(
            &f.owner,
            &f.agent,
            &f.token,
            &10,
            &20,
            &Vec::from_array(&f.env, [f.payee.clone()]),
            &(1_700_000_000 + 60),
            &0,
        ),
        Err(Ok(Error::Paused))
    );

    // Exits stay open.
    f.client.withdraw_unspent(&f.mandate_id, &50);
    assert_eq!(f.client.escrow(&f.mandate_id), 200);
    f.client.revoke(&f.mandate_id);

    f.client.unpause();
    assert!(!f.client.is_paused());
}

#[test]
fn unpause_restores_payments() {
    let f = setup();
    f.client.pause();
    f.client.unpause();
    f.client.propose_payment(&f.mandate_id, &f.payee, &10);
    assert_eq!(balance(&f, &f.payee), 10);
}

#[test]
fn pause_and_upgrade_need_the_admin() {
    let f = setup();
    f.client.pause();
    let auths = f.env.auths();
    assert_eq!(auths.len(), 1);
    assert_eq!(auths[0].0, f.admin);
}

#[test]
#[should_panic]
fn stranger_cannot_pause() {
    let env = Env::default();
    let admin = Address::generate(&env);
    let id = env.register(BridlePolicy, (admin,));
    // No auth mocked: the admin did not sign, so pause must fail.
    BridlePolicyClient::new(&env, &id).pause();
}

#[test]
#[should_panic]
fn stranger_cannot_upgrade() {
    let env = Env::default();
    let admin = Address::generate(&env);
    let id = env.register(BridlePolicy, (admin,));
    BridlePolicyClient::new(&env, &id).upgrade(&soroban_sdk::BytesN::from_array(&env, &[7u8; 32]));
}

#[test]
fn admin_handover_is_two_step() {
    let f = setup();
    assert_eq!(f.client.try_accept_admin(), Err(Ok(Error::NoPendingAdmin)));
    let next = Address::generate(&f.env);
    f.client.propose_admin(&next);
    assert_eq!(f.client.admin(), f.admin); // unchanged until accepted
    f.client.accept_admin();
    assert_eq!(f.env.auths()[0].0, next);
    assert_eq!(f.client.admin(), next);
    assert_eq!(f.client.try_accept_admin(), Err(Ok(Error::NoPendingAdmin)));
}

#[test]
fn expired_rule_takes_no_deposits() {
    let f = setup();
    f.env.ledger().set_timestamp(1_700_000_000 + 3_600);
    assert_eq!(f.client.try_deposit(&f.mandate_id, &10), Err(Ok(Error::Expired)));
    // The owner can still take the money back.
    f.client.withdraw_unspent(&f.mandate_id, &250);
}

// ---- fees ----------------------------------------------------------------

#[test]
fn default_has_no_fee() {
    let f = setup();
    assert_eq!(f.client.fee_config(), (0, None));
    assert_eq!(f.client.get_mandate(&f.mandate_id).fee_bps, 0);
    f.client.propose_payment(&f.mandate_id, &f.payee, &50);
    assert_eq!(balance(&f, &f.payee), 50);
    assert_eq!(f.client.escrow(&f.mandate_id), 200);
}

#[test]
fn fee_applies_only_to_rules_created_after_it_is_set() {
    let f = setup();
    let treasury = Address::generate(&f.env);
    f.client.set_fee(&100, &treasury); // 1%
    // The existing rule keeps its zero rate.
    f.client.propose_payment(&f.mandate_id, &f.payee, &50);
    assert_eq!(balance(&f, &treasury), 0);

    let id = mandate_for(&f, &f.owner, &f.agent, &f.payee, 1_000);
    assert_eq!(f.client.get_mandate(&id).fee_bps, 100);
    f.client.deposit(&id, &303);
    f.client.propose_payment(&id, &f.payee, &300);
    assert_eq!(balance(&f, &treasury), 3);
    assert_eq!(f.client.escrow(&id), 0);
    // Caps count only the payment, not the fee.
    assert_eq!(f.client.get_mandate(&id).spent, 300);
}

#[test]
fn fee_must_be_covered_by_escrow() {
    let f = setup();
    let treasury = Address::generate(&f.env);
    f.client.set_fee(&100, &treasury);
    let id = mandate_for(&f, &f.owner, &f.agent, &f.payee, 1_000);
    f.client.deposit(&id, &300);
    assert_eq!(f.client.try_propose_payment(&id, &f.payee, &300), Err(Ok(Error::InsufficientEscrow)));
}

#[test]
fn fee_is_capped_at_one_percent() {
    let f = setup();
    let treasury = Address::generate(&f.env);
    assert_eq!(f.client.try_set_fee(&101, &treasury), Err(Ok(Error::InvalidFee)));
}

// ---- watchers ------------------------------------------------------------

fn watcher_setup(f: &Fixture) -> Address {
    let w = Address::generate(&f.env);
    f.client.set_watchers(&f.mandate_id, &Vec::from_array(&f.env, [w.clone()]), &600);
    w
}

#[test]
fn watcher_freeze_stops_payments_until_hold_ends() {
    let f = setup();
    let w = watcher_setup(&f);
    let until = f.client.freeze(&f.mandate_id, &w);
    assert_eq!(until, 1_700_000_000 + 600);
    assert_eq!(f.client.try_propose_payment(&f.mandate_id, &f.payee, &10), Err(Ok(Error::Frozen)));
    // Owner can still exit while frozen.
    f.client.withdraw_unspent(&f.mandate_id, &10);
    f.env.ledger().set_timestamp(1_700_000_000 + 600);
    f.client.propose_payment(&f.mandate_id, &f.payee, &10);
}

#[test]
fn owner_can_unfreeze_early() {
    let f = setup();
    let w = watcher_setup(&f);
    f.client.freeze(&f.mandate_id, &w);
    f.client.unfreeze(&f.mandate_id);
    f.client.propose_payment(&f.mandate_id, &f.payee, &10);
}

#[test]
fn only_watchers_can_freeze() {
    let f = setup();
    watcher_setup(&f);
    assert_eq!(f.client.try_freeze(&f.mandate_id, &f.stranger), Err(Ok(Error::NotWatcher)));
    assert_eq!(f.client.try_freeze(&f.mandate_id, &f.agent), Err(Ok(Error::NotWatcher)));
}

#[test]
fn refreezing_never_reaches_past_one_hold() {
    let f = setup();
    let w = watcher_setup(&f);
    f.client.freeze(&f.mandate_id, &w);
    f.env.ledger().set_timestamp(1_700_000_000 + 300);
    assert_eq!(f.client.freeze(&f.mandate_id, &w), 1_700_000_000 + 300 + 600);
}

#[test]
fn watcher_limits() {
    let f = setup();
    let mut many = Vec::new(&f.env);
    for _ in 0..6 {
        many.push_back(Address::generate(&f.env));
    }
    assert_eq!(f.client.try_set_watchers(&f.mandate_id, &many, &600), Err(Ok(Error::InvalidWatchers)));
    let one = Vec::from_array(&f.env, [Address::generate(&f.env)]);
    assert_eq!(f.client.try_set_watchers(&f.mandate_id, &one, &30), Err(Ok(Error::InvalidWatchers)));
    assert_eq!(f.client.try_set_watchers(&f.mandate_id, &one, &(8 * 24 * 3600)), Err(Ok(Error::InvalidWatchers)));
    // Clearing the list is always allowed.
    f.client.set_watchers(&f.mandate_id, &Vec::new(&f.env), &0);
    assert_eq!(f.client.get_mandate(&f.mandate_id).hold_secs, 0);
}

#[test]
fn set_watchers_needs_the_owner() {
    let f = setup();
    watcher_setup(&f);
    assert_eq!(f.env.auths()[0].0, f.owner);
}
