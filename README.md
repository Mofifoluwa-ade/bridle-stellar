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
4. The operator (admin, set at deploy) can `pause` the contract: new
   rules, deposits, approvals and agent payments stop with `Paused`, while
   `revoke` and `withdraw_unspent` keep working so owners can always get
   their money out. `upgrade(wasm_hash)` swaps the code in place: the
   contract id, rules and escrow balances stay the same. Admin hand-over is
   two-step: `propose_admin`, then the new admin calls `accept_admin`.
5. Fees: the admin can `set_fee(fee_bps, fee_to)`, at most 1%. Each rule
   keeps the rate it was created with, so a change never alters an
   existing rule. The fee comes out of the rule's escrow on top of the
   payment and does not count toward the caps. Default: no fee.
6. Watchers: the owner can `set_watchers(mandate_id, watchers, hold_secs)`
   (up to 5 accounts, hold 1 minute to 7 days). A watcher can `freeze` the
   rule, which stops agent payments for one hold time; the owner can
   `unfreeze` early or revoke. Watchers never move money.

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

### Version 2 (admin, pause, upgrade): to deploy

Version 2 adds a constructor, so it gets a new contract id. After this one
deploy, later code changes go through `upgrade` and the id stays fixed.
Deploy from the Stellar deployer account and pass it as admin:

```sh
stellar contract build
stellar contract deploy \
  --wasm target/wasm32v1-none/release/bridle_policy.wasm \
  --source <deployer identity> --network testnet \
  -- --admin GBU2SQRGJ3UGKANUFYCRNTVSVBBSHBQ7GCR7JGWFUAVDGJCHD5GV7YM7
```

Later upgrades:

```sh
HASH=$(stellar contract upload --wasm target/wasm32v1-none/release/bridle_policy.wasm \
  --source <deployer identity> --network testnet)
stellar contract invoke --id <contract id> --source <deployer identity> \
  --network testnet -- upgrade --wasm_hash "$HASH"
```

Emergency stop: `-- pause` (and `-- unpause`) with the same source.

Other changes in version 2: `deposit` into an expired rule reverts with
`Expired` (it could never pay out), and `MandateCreated` now carries the
owner and agent so indexers need no extra read. New errors: `Paused` (15),
`NoPendingAdmin` (16), `Frozen` (17), `NotWatcher` (18), `InvalidFee` (19),
`InvalidWatchers` (20). `PaymentMade` carries the fee taken. `version()`
returns 2.

### Version 2 (live)

Current deployment (deployed 16 Dec 2026 from `main` at `1323bd3`):

- Contract ID: `CCZRQSU3XTSUMBQSOMHYRJOEW5VCL5XR3OWWUM4A237ZDSW5HFL5IQHM`
  ([Stellar Lab](https://lab.stellar.org/r/testnet/contract/CCZRQSU3XTSUMBQSOMHYRJOEW5VCL5XR3OWWUM4A237ZDSW5HFL5IQHM))
- Admin: `GBU2SQRGJ3UGKANUFYCRNTVSVBBSHBQ7GCR7JGWFUAVDGJCHD5GV7YM7`
- Wasm hash: `f566449ded833ced0e3883f99027309e8c0ee5792ddfa81c1ebbbdc2d4f7cbdd`
- Wasm upload: `a7b4d17ee61b4edcb782fde48a6d72d7f11331c6ee37f85b8d358051bf46461e`
- Deploy and constructor: `99c962e201665c8261834453cac79a541e7ab474472a34fd1ac80edffddf3ce1`
- Checked after deploy: `version()` 2, `admin()` the deployer, `is_paused()` false,
  `fee_config()` no fee. Code changes now go through `upgrade`, so the id stays fixed.

### Version 1 (retired)

Retired 16 Dec 2026. Its rules stay on chain, and owners can still `revoke` and `withdraw` them.
Deployment (per-mandate escrow, deployed 15 Dec 2026):

- Contract ID: `CDJA762DJFS2QSP3634CTGHCC6NGLXZKZE5WFCQUH4PTQXEVSHQOORJZ`
  ([Stellar Lab](https://lab.stellar.org/r/testnet/contract/CDJA762DJFS2QSP3634CTGHCC6NGLXZKZE5WFCQUH4PTQXEVSHQOORJZ))
- Wasm hash: `8c27ab084bcf8b62e67d5d74a942ff1350f4cc5f79657fcd5910c7b81b772722`
- Asset (native XLM SAC): `CDLZFC3SYJYDZT7K67VZ75HPJVIEUVNIXF47ZG2FB2RMQQVU2HHGCYSC`
- Version 1 has no constructor, admin, pause or upgrade. Each mandate names
  its own asset.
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
  between mandates, no draining by strangers), operator controls (pause
  keeps exits open, admin-only pause and upgrade, two-step admin hand-over)
- `scripts/demo.sh` — testnet demo

## Limitations (MVP, stated plainly)

- Fund mandates only with `deposit`. Tokens transferred to the contract
  directly are not credited to any mandate and cannot be withdrawn.
- Mandates and approvals are persistent entries kept alive ~30 days from
  their last use; an untouched mandate past that needs a restore.
- One asset per mandate; create multiple mandates for multiple assets.
- The Bridle app (usebridle.xyz, Stellar rail) is the frontend; this repo
  also ships a CLI demo script.
- The admin can pause and upgrade. Pausing never blocks owners from
  revoking or withdrawing, but an upgrade replaces the code, so the admin
  key must be kept safe.
- Not audited. Testnet only; do not use with real funds.
