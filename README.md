# SpendGuard — spending limits for AI agents on Stellar

AI agents that pay for APIs, data, and services need a hard spending cap
they cannot talk their way past. A prompt is not a cap. SpendGuard is a
Soroban smart contract that holds testnet XLM in a vault and enforces an
owner-set policy on every payment the agent requests:

- **Daily limit** in stroops, with an automatic window rollover
- **Per-transaction cap** so one payment can never drain the day
- **Lifetime cap** with total-spent tracking, so the vault has a hard end
- **Expiry ledger** after which the agent can spend nothing
- **Optional allowlist** of destination accounts (max 16)
- **Pause switch** the owner can flip instantly
- **Agent rotation** if the agent key is compromised
- **Owner withdraw** to recover or shut down the vault

The agent calls `request_spend(dest, amount)`. The contract checks the
policy, then either transfers XLM and emits a `Spend` event, or returns a
typed error (`Paused`, `Expired`, `OverDailyLimit`, `NotAllowlisted`,
`NotAgent`, …) and moves nothing. The agent cannot raise its own limit:
policy changes, pause, and allowlist edits are owner-auth only.

Built for **Stellar Hacks: Full Orbit** (DoraHacks), Dec 14–30, 2026.
All work in this repo was done inside the submission window.

## Live on Stellar testnet

- **Dashboard:** https://charry99.github.io/spendguard/ — *The Vault Observatory*: an orbital ring showing today's remaining allowance, five live policy gates, window/expiry countdowns, and an **Attack Theatre** that runs four drain attempts (prompt-injection drain, slow drip, wrong destination, hypothetical pause) against the real live policy, plus a spend checker. Read-only; reads the live policy from testnet RPC, shows a clear no-data state if RPC fails, never sample data.

- **Contract:** `CA3S32YP3KYTSBWH5PLUDSXWWCDUYGNMYDSNECTUKR5DR4N3YAJD2BQP`
  ([Stellar Expert](https://stellar.expert/explorer/testnet/contract/CA3S32YP3KYTSBWH5PLUDSXWWCDUYGNMYDSNECTUKR5DR4N3YAJD2BQP))
- **Owner:** `GACB3IT3MXGVJGBKESWO5UDLOYCQFRKOZRQF5BXRHVAD7CQKO6U6VAO4`
- **Agent:** `GDBEVHA5ESVFRV4YEPLMEW5XH5GAGIOEMLABWT5AKRNPWQ3PYMTMDOUC`
- **Allowlisted destination:** `GBDPDDEOD6WQO3JXCUYKP5ATJFKP7A3U2Z2WX4IZRLNFS3L37VUMNKIQ`
- **Policy (v2):** 5 XLM/day, 2 XLM per transaction, 50 XLM lifetime,
  expiry ledger 6,800,000, vault funded with 100 test XLM, allowlist 1 entry
- **Native XLM SAC (testnet):** `CDLZFC3SYJYDZT7K67VZ75HPJVIEUVNIXF47ZG2FB2RMQQVU2HHGCYSC`
- **WASM hash (v2):** `6e035474136b7be32d3c60c071c0b06f0a4177ffe8b64c5e4cc96f642ee55343`

### Transaction evidence (testnet)

| Step | Transaction |
| --- | --- |
| Deploy v2 vault | [`030e8c13…318933`](https://stellar.expert/explorer/testnet/tx/030e8c137a976f73ef3f552f48d878c31ff2d5e4c6b43f9e132da35be4318933) |
| Fund vault with 100 XLM | [`250e5ae2…e056`](https://stellar.expert/explorer/testnet/tx/250e5ae2ca4eae4edf492ec6a2417d4e0e8ff569973fdebb54c637df5cebe056) |
| Owner adds destination to allowlist | [`06e9d04a…0379`](https://stellar.expert/explorer/testnet/tx/06e9d04a826581fe08456cd41c0796f5e62f676bee79e969f2555e7646a50379) |
| Agent spends 1 XLM inside policy (remaining: 4 XLM) | [`b59f0f8a…43bb`](https://stellar.expert/explorer/testnet/tx/b59f0f8a4c2ef912756b8617819d026b98105ba1ce697283ec812b4282e643bb) |

Blocked attempts, reproduced live against the deployed contract (the Stellar
CLI simulates first, so a rejected spend is never submitted and no fee is
paid — that is the guardrail working, and anyone can re-run these):

```text
$ stellar contract invoke --id spend_guard --source-account spendguard-agent \
    --network testnet -- request_spend --caller <AGENT> --dest <DEST> --amount 30000000
❌ error: transaction simulation failed: HostError: Error(Contract, #10)  # OverPerTxLimit (2 XLM cap)

# while paused, even a 1 XLM spend:
❌ error: transaction simulation failed: HostError: Error(Contract, #1)   # Paused
```

## How to run

Prerequisites: Rust 1.91+ (`rustup target add wasm32v1-none`) and
[Stellar CLI](https://developers.stellar.org/docs/tools/cli/install-cli)
30.x. Verified with rustc 1.100.1, stellar-cli 30.0.1, soroban-sdk 30.0.0.
No environment variables or secrets are needed to build, test, or view the
dashboard. Testnet keys, if you deploy your own copy, stay in your local
Stellar CLI config and must never be committed.

**One command to see the live policy** (read-only simulation, no key needed
beyond any local identity):

```sh
stellar contract invoke --id CA3S32YP3KYTSBWH5PLUDSXWWCDUYGNMYDSNECTUKR5DR4N3YAJD2BQP \
  --network testnet --source-account <any-testnet-identity> -- get_policy
```

**Run the tests** (23 tests: inside/over daily limit, crossing spend, pause,
expiry, allowlist, non-agent, non-owner, window reset, invalid inputs,
per-tx cap, lifetime cap, owner withdraw, agent rotation, vault balance):

```sh
cargo test
```

**Build the contract:**

```sh
stellar contract build
# -> target/wasm32v1-none/release/spend_guard.wasm
```

**View the dashboard** (static page, reads the live policy from testnet RPC
by simulation; shows a clear no-data state if RPC fails, never sample data):

```sh
python3 -m http.server 8000 --directory docs
# open http://localhost:8000
```

**Run the agent demo** against your own deployment (allowed spend, then an
over-limit attempt the contract rejects):

```sh
CONTRACT_ID=<C...> AGENT=<G...> DEST=<G...> ./scripts/agent-demo.sh
```

**Deploy your own copy on testnet** (Friendbot funds the keys, zero budget):

```sh
stellar keys generate spendguard-owner --network testnet --fund
stellar keys generate spendguard-agent --network testnet --fund
stellar contract build
stellar contract deploy \
  --wasm target/wasm32v1-none/release/spend_guard.wasm \
  --source-account spendguard-owner --network testnet --alias spend_guard -- \
  --owner <OWNER_G...> --agent <AGENT_G...> \
  --token CDLZFC3SYJYDZT7K67VZ75HPJVIEUVNIXF47ZG2FB2RMQQVU2HHGCYSC \
  --daily_limit 50000000 --expiry_ledger <current_ledger + 518400> \
  --per_tx_limit 20000000 --lifetime_limit 500000000
# fund the vault: normal XLM payment to the contract address, e.g. via the SAC
stellar contract invoke --id CDLZFC3SYJYDZT7K67VZ75HPJVIEUVNIXF47ZG2FB2RMQQVU2HHGCYSC \
  --source-account spendguard-owner --network testnet -- \
  transfer --from <OWNER_G...> --to <CONTRACT_C...> --amount 1000000000
```

## Contract interface

`contracts/spend-guard/src/lib.rs`, one small contract, instance storage,
typed errors, an event on every state change.

| Function | Who | What |
| --- | --- | --- |
| `__constructor(owner, agent, token, daily_limit, expiry_ledger, per_tx_limit, lifetime_limit)` | deployer | Create vault |
| `set_policy(caller, daily_limit, expiry_ledger, per_tx_limit, lifetime_limit)` | owner | Change caps/expiry |
| `rotate_agent(caller, new_agent)` | owner | Replace compromised agent |
| `withdraw(caller, amount)` | owner | Recover vault funds |
| `set_allowlist(caller, dest, allowed)` | owner | Edit allowlist (empty = any dest) |
| `pause(caller)` / `resume(caller)` | owner | Block / allow all spends |
| `request_spend(caller, dest, amount) -> remaining` | agent | Pay inside policy or typed error |
| `get_policy()` | anyone | Limit, spent, remaining, expiry, paused, owner, agent |
| `is_allowlisted(dest)` | anyone | Allowlist check |

Funding is a normal XLM payment to the contract address. There is no
deposit function to trust or exploit.

## Who it is for

Anyone giving an AI agent a wallet: agent platforms, API sellers who want
prepaid agent budgets, and owners who want a hard cap plus a pause button
instead of trusting the agent's instructions. The policy lives in Soroban,
so it holds even if the agent is prompt-injected.

## Honest limits

- **Testnet prototype. Not audited. Do not use with real funds.**
- One asset in v1: native XLM through its Stellar Asset Contract.
- One agent per vault; deploy one vault per agent.
- The "day" window is a ledger approximation (17,280 ledgers at ~5s per
  ledger), not a calendar day. It is tested and stated, not hidden.
- Blocked spends are rejected in simulation, so they produce a typed error,
  not an on-chain failed transaction. Allowed spends, pause/resume, and
  policy changes are on-chain with events.
- The dashboard is read-only. Owner actions run through the documented CLI
  commands above; no wallet-connect flow is claimed.
- No users, revenue, or mainnet deployment is claimed.
- Testnet state can reset; if the contract ID stops resolving, redeploy
  with the steps above.

## Layout

```text
contracts/spend-guard/src/lib.rs   contract
contracts/spend-guard/src/test.rs  16 unit tests
docs/index.html                static live-policy dashboard
scripts/agent-demo.sh              agent demo (allowed + blocked spend)
```

MIT licensed.
