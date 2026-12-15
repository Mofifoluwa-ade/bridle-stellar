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

Current deployment (per-mandate escrow, deployed 15 Dec 2026):

- Contract ID: `CDJA762DJFS2QSP3634CTGHCC6NGLXZKZE5WFCQUH4PTQXEVSHQOORJZ`
  ([Stellar Lab](https://lab.stellar.org/r/testnet/contract/CDJA762DJFS2QSP3634CTGHCC6NGLXZKZE5WFCQUH4PTQXEVSHQOORJZ))
- Wasm hash: `8c27ab084bcf8b62e67d5d74a942ff1350f4cc5f79657fcd5910c7b81b772722`
- Asset (native XLM SAC): `CDLZFC3SYJYDZT7K67VZ75HPJVIEUVNIXF47ZG2FB2RMQQVU2HHGCYSC`
- No constructor or `initialize`: the contract has no global admin or asset.
  Deploy the wasm, then call `create_mandate` (each mandate names its own
  asset) and fund it with `deposit`.
- Demo transactions (15 Dec 2026, amounts in stroops):
  - deploy: `40572bbaba2d2c1ddc7849914aa3672014538ae64a5da7747c4c25b963c65c6e`
  - create mandate 0 (per-tx cap 100, total cap 250, review > 60):
    `3e609d515f33c086a8613147405114079d82f79df0042d0ddcbf7395dc554247`
  - deposit 250 into mandate 0's escrow:
    `62232f8f7e4d8c665a900aad8e369e307ac1764b24e96af06233568f07149424`
  - stranger creates mandate 1 (tx
    `7ded4b38dcf2c68833db1e5dcfca2091d67291e3cb109d03b5753516f4609153`)
    and tries `withdraw_unspent`: reverted in simulation
    (`Error(Contract, #14)` InsufficientEscrow), no funds moved
  - agent pays 40 to the approved payee:
    `f0527af956366d993d5c830a52ca49b1a7c0361701a384e56d039183d408e17c`
  - over-cap (101), unapproved payee (10), and over-threshold (80) attempts
    all reverted in simulation (`Error(Contract, #9/#11/#12)`) — no tx
    submitted, no funds moved
  - owner approves 80:
    `5a313359200fa88cc76a49c57dc229750dc5d571f52b2eaba5576c9aa8c596a8`
  - agent pays approved 80:
    `f2866540f055a79a29b24b46824c2ab67e131c1d34e3ed696ff766545845c14c`
  - owner revokes:
    `ad07fda1e3ae5d44142a15aa8795eadb54404c7ef72ffeea85ec194d39c35864`;
    further agent payment reverted (`Error(Contract, #6)` Revoked)
  - final state before withdrawal: spent 120 / total cap 250, escrow 130,
    revoked
  - owner withdraws remaining 130:
    `8e064f4bcc26c8b75c4c05ee36bd045077b060096899ed597c0e10db0bc59d95`
    (escrow 0)

**Superseded — do not use.** The first deployment
(`CDEG2CHCISCL4VL3DO4ANBV6PWOTN3WNGA3EVYWBKXBYPPJZKUCHJELN`) pooled escrow per
asset: anyone could create a mandate with a large cap and `withdraw_unspent`
from funds other owners had escrowed. It must not hold funds.

## Demo screenshots

Captured 15 Dec 2026 from Stellar Expert and the Bridle app (local run
configured with the new contract id):

- `screenshots/01-contract-overview.jpeg` — contract history after the demo
- `screenshots/02-deposit.jpeg` — owner deposits 250 into mandate 0's escrow
- `screenshots/03-approve.jpeg` — owner approves the 80 payment
- `screenshots/04-withdraw.jpeg` — owner withdraws the remaining 130
- `screenshots/05-pay40.jpeg` — agent pays 40 under the caps
- `screenshots/06-revoke.jpeg` — owner revokes the mandate
- `screenshots/07-app-dashboard.jpeg` — Bridle Stellar dashboard
- `screenshots/08-app-rules.jpeg` — Bridle rules list showing rule 0
- `screenshots/09-app-create-rule.jpeg` — Bridle create-rule form
- `screenshots/10-app-manage-rule.jpeg` — Bridle manage-rule actions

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
