# Bridle for Stellar agents

**Give the agent a limit, not the keys.**

AI agents that pay for things (x402 endpoints, APIs, services) usually get a
hot wallet. One prompt injection or one compromised key and the whole
balance is gone. Bridle replaces the hot wallet with a *mandate*: budget
rules enforced on-chain by a Soroban contract, so the agent can only spend
inside boundaries the owner set — and the owner can revoke instantly.

Built fresh for **Stellar Hacks: Full Orbit** (Dec 2026). Testnet only.

## How it works

1. Owner calls `create_mandate` on the `bridle_policy` contract with:
   - `agent` — the only address allowed to propose payments
   - `asset` — a Stellar Asset Contract (e.g. native XLM SAC, USDC SAC)
   - `per_tx_cap` / `total_cap` — hard spend ceilings
   - `payees` — allowlist of recipient addresses
   - `expiry` — mandate dies at this timestamp
   - `review_threshold` — payments above this need one-time owner approval

   then funds it with `deposit(mandate_id, amount)`. Escrow is held per
   mandate: payments and withdrawals only draw from that mandate's own
   `escrow`, never from funds deposited for another mandate.
2. Agent calls `propose_payment(mandate_id, payee, amount)`. Every rule is
   checked on-chain. Violations revert with a specific error
   (`OverPerTxCap`, `OverTotalCap`, `PayeeNotAllowed`, `Expired`,
   `Revoked`, `NeedsReview`, `InsufficientEscrow`) and no funds move.
3. Owner can `approve_payment` (exact payee + amount, single use),
   `revoke` the mandate at any time, and `withdraw_unspent` from that
   mandate's escrow (also after revoke or expiry).

The agent never holds the funds and never holds a key that can move them
outside the mandate. That is the whole point.

## Demo (testnet)

Identities `bridle-owner`, `bridle-agent`, `bridle-payee`,
`bridle-stranger` funded via friendbot. `scripts/demo.sh` runs the full story: create mandate → deposit 250 →
stranger tries to withdraw it ✗ →
agent pays 40 ✓ → agent tries 101 (over cap) ✗ → unapproved payee ✗ →
over review threshold ✗ → owner approves exact payment → agent pays 80 ✓ →
owner revokes → agent blocked ✗ → owner withdraws the rest.

Honest scope note: the paid-endpoint leg is a plain SAC transfer through
the policy contract, not a live x402 facilitator integration. The policy
checks are the product; x402 is the intended caller.

## Testnet deployment

**Superseded — do not use.** The deployment below is the first version, where
escrow was pooled per asset: anyone could create a mandate with a large cap
and `withdraw_unspent` (repeatedly) from funds other owners had escrowed. The
current source fixes this with per-mandate escrow (`deposit`). Redeploy it and
record the new contract id here.

- Old contract ID: `CDEG2CHCISCL4VL3DO4ANBV6PWOTN3WNGA3EVYWBKXBYPPJZKUCHJELN`
  ([Stellar Lab](https://lab.stellar.org/r/testnet/contract/CDEG2CHCISCL4VL3DO4ANBV6PWOTN3WNGA3EVYWBKXBYPPJZKUCHJELN))
- Wasm hash: `b56651f9c81ca591cb8330976f5394165dd075b6dd32cd0142aaea68c4c59a6c`
- Asset (native XLM SAC): `CDLZFC3SYJYDZT7K67VZ75HPJVIEUVNIXF47ZG2FB2RMQQVU2HHGCYSC`
- Demo transactions (14 Dec 2026, amounts in stroops):
  - deploy: `3e608f673c2ff85316b608a9d1fef6070556c80c695f4fb9b1bc60eec6e1246a`
  - create mandate: `ab09130796b705866842d05f3a36fd5867a50c6cb4d3b1f7c5fe78c1fbc55e04`
  - agent pays 40: `3099d7e6e49417b8cda5e77225441c379648d13c14d8b95f72933e1851e3f84b`
  - over-cap (101), unapproved payee, and over-threshold (80) attempts all
    reverted in simulation (`Error(Contract, #9/#11/#12)`) — no tx submitted,
    no funds moved
  - owner approves 80: `74584d86329caa8d3f187f0000dac8e6ab54c9d21ef08e1e288457d123fcc7b4`
  - agent pays approved 80: `5830d2155ab91073ad9ab234da20e46228108e29815cb8f854dea5c081552b82`
  - owner revokes: `06168f79578f9e2cc971d8bcb5bab958e4d2eb8e3a01a7a98bc0260db6386f69`;
    further agent payment reverted (`Error(Contract, #6)` Revoked)
  - final state: spent 120 / total cap 250, revoked

## Build & test

```sh
cargo test
stellar contract build
```

## Layout

- `contracts/bridle_policy/src/lib.rs` — the contract
- `contracts/bridle_policy/src/test.rs` — tests: caps, payee allowlist,
  expiry, revoke, review threshold + single-use approval, spent accounting,
  invalid params, per-mandate escrow (deposit, withdrawal, isolation
  between mandates, no draining by strangers)
- `scripts/demo.sh` — testnet demo

## Limitations (MVP, stated plainly)

- Fund mandates only with `deposit`. Tokens transferred to the contract
  directly are not credited to any mandate and cannot be withdrawn.
- Mandates and approvals are persistent entries kept alive ~30 days from
  their last use; an untouched mandate past that needs a restore.
- One asset per mandate; create multiple mandates for multiple assets.
- No frontend yet — CLI/demo script only.
- Not audited. Testnet only; do not use with real funds.
