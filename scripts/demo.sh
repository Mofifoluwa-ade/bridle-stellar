#!/usr/bin/env bash
# Bridle on Stellar — testnet demo.
# Owner creates a mandate and funds its own escrow; agent pays within it;
# agent attempts over the per-tx cap, to an unapproved payee, and after
# revoke — all blocked. A stranger cannot withdraw the owner's escrow.
# Prereqs: stellar CLI, identities owner/agent/payee/stranger funded on
# testnet (stellar keys generate --fund), CONTRACT_ID + ASSET_ID exported.
set -euo pipefail
NETWORK="${NETWORK:-testnet}"
# Optional: STELLAR_CONFIG_DIR for a non-default identity store.
# A subshell body, not braces: with `set -e`, a failing `command` inside a
# function called in a `cmd || true` list still exits the script in bash.
stellar() ( command stellar ${STELLAR_CONFIG_DIR:+--config-dir "$STELLAR_CONFIG_DIR"} "$@" )
: "${CONTRACT_ID:?set CONTRACT_ID}"
: "${ASSET_ID:?set ASSET_ID (SAC address, e.g. native XLM SAC)}"

OWNER=$(stellar keys address bridle-owner)
AGENT=$(stellar keys address bridle-agent)
PAYEE=$(stellar keys address bridle-payee)
STRANGER=$(stellar keys address bridle-stranger)
EXPIRY=$(( $(date +%s) + 86400 ))

echo "== owner creates mandate: per-tx cap 100, total 250, review > 60 =="
stellar contract invoke --id "$CONTRACT_ID" --source bridle-owner --network "$NETWORK" -- \
  create_mandate --owner "$OWNER" --agent "$AGENT" --asset "$ASSET_ID" \
  --per_tx_cap 100 --total_cap 250 --payees "[\"$PAYEE\"]" \
  --expiry "$EXPIRY" --review_threshold 60

echo "== owner deposits 250 into mandate 0's own escrow =="
# Never transfer to the contract directly: only deposit credits a mandate.
stellar contract invoke --id "$CONTRACT_ID" --source bridle-owner --network "$NETWORK" -- \
  deposit --mandate_id 0 --amount 250

echo "== stranger makes their own mandate and tries to withdraw (should fail: InsufficientEscrow) =="
stellar contract invoke --id "$CONTRACT_ID" --source bridle-stranger --network "$NETWORK" -- \
  create_mandate --owner "$STRANGER" --agent "$STRANGER" --asset "$ASSET_ID" \
  --per_tx_cap 250 --total_cap 250 --payees "[\"$STRANGER\"]" \
  --expiry "$EXPIRY" --review_threshold 0
stellar contract invoke --id "$CONTRACT_ID" --source bridle-stranger --network "$NETWORK" -- \
  withdraw_unspent --mandate_id 1 --amount 250 || true

echo "== agent pays 40 to approved payee (should succeed) =="
stellar contract invoke --id "$CONTRACT_ID" --source bridle-agent --network "$NETWORK" -- \
  propose_payment --mandate_id 0 --payee "$PAYEE" --amount 40

echo "== agent tries 101, over per-tx cap (should fail: OverPerTxCap) =="
stellar contract invoke --id "$CONTRACT_ID" --source bridle-agent --network "$NETWORK" -- \
  propose_payment --mandate_id 0 --payee "$PAYEE" --amount 101 || true

echo "== agent tries unapproved payee (should fail: PayeeNotAllowed) =="
stellar contract invoke --id "$CONTRACT_ID" --source bridle-agent --network "$NETWORK" -- \
  propose_payment --mandate_id 0 --payee "$STRANGER" --amount 10 || true

echo "== agent tries 80, over review threshold (should fail: NeedsReview) =="
stellar contract invoke --id "$CONTRACT_ID" --source bridle-agent --network "$NETWORK" -- \
  propose_payment --mandate_id 0 --payee "$PAYEE" --amount 80 || true

echo "== owner approves that exact payment; agent retries (succeeds) =="
stellar contract invoke --id "$CONTRACT_ID" --source bridle-owner --network "$NETWORK" -- \
  approve_payment --mandate_id 0 --payee "$PAYEE" --amount 80
stellar contract invoke --id "$CONTRACT_ID" --source bridle-agent --network "$NETWORK" -- \
  propose_payment --mandate_id 0 --payee "$PAYEE" --amount 80

echo "== owner revokes; agent tries again (should fail: Revoked) =="
stellar contract invoke --id "$CONTRACT_ID" --source bridle-owner --network "$NETWORK" -- \
  revoke --mandate_id 0
stellar contract invoke --id "$CONTRACT_ID" --source bridle-agent --network "$NETWORK" -- \
  propose_payment --mandate_id 0 --payee "$PAYEE" --amount 10 || true

echo "== final mandate state =="
stellar contract invoke --id "$CONTRACT_ID" --source bridle-owner --network "$NETWORK" -- \
  get_mandate --mandate_id 0

echo "== owner withdraws what is left of mandate 0's escrow (130) =="
stellar contract invoke --id "$CONTRACT_ID" --source bridle-owner --network "$NETWORK" -- \
  withdraw_unspent --mandate_id 0 --amount 130
