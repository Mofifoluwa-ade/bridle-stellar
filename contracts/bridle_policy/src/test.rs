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
    mandate_id: u64,
}

/// per_tx_cap 100, total_cap 250, review_threshold 60, expiry now+3600,
/// escrow funded with 1_000.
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
    let contract_id = env.register(BridlePolicy, ());
    let client = BridlePolicyClient::new(&env, &contract_id);

    token::StellarAssetClient::new(&env, &token).mint(&contract_id, &1_000);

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

    Fixture {
        env,
        client,
        token,
        owner,
        agent,
        payee,
        stranger,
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
    // unspent = 200; asking for more fails
    assert_eq!(
        f.client
            .try_withdraw_unspent(&f.mandate_id, &201)
            .unwrap_err()
            .unwrap(),
        Error::InvalidAmount
    );
    f.client.withdraw_unspent(&f.mandate_id, &200);
    assert_eq!(balance(&f, &f.owner), 200);
}
