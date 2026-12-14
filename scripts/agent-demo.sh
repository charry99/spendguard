#!/usr/bin/env bash
# SpendGuard agent demo (Stellar testnet only).
#
# Acts as the AI agent: reads the live policy, makes a small payment inside
# the policy, then tries an over-limit payment and shows the contract
# rejecting it. The agent cannot exceed its cap even when it tries.
#
# Required env:
#   CONTRACT_ID   deployed SpendGuard contract id (C...)
#   AGENT         agent account address (G...)
#   DEST          destination account address (G...)
# Optional env:
#   AGENT_KEY     stellar CLI identity name for the agent (default: spendguard-agent)
#   SMALL_STROOPS allowed payment size (default: 10000000 = 1 XLM)
#   BIG_STROOPS   over-limit attempt size (default: 1000000000 = 100 XLM)
set -u
: "${CONTRACT_ID:?set CONTRACT_ID}"
: "${AGENT:?set AGENT}"
: "${DEST:?set DEST}"
AGENT_KEY="${AGENT_KEY:-spendguard-agent}"
SMALL_STROOPS="${SMALL_STROOPS:-10000000}"
BIG_STROOPS="${BIG_STROOPS:-1000000000}"

echo "== Live policy =="
stellar contract invoke --id "$CONTRACT_ID" --network testnet \
  --source-account "$AGENT_KEY" -- get_policy

echo
echo "== Agent requests $SMALL_STROOPS stroops (inside policy, should succeed) =="
stellar contract invoke --id "$CONTRACT_ID" --network testnet \
  --source-account "$AGENT_KEY" -- \
  request_spend --caller "$AGENT" --dest "$DEST" --amount "$SMALL_STROOPS"
echo "exit code: $?"

echo
echo "== Agent requests $BIG_STROOPS stroops (over limit, contract must reject) =="
stellar contract invoke --id "$CONTRACT_ID" --network testnet \
  --source-account "$AGENT_KEY" -- \
  request_spend --caller "$AGENT" --dest "$DEST" --amount "$BIG_STROOPS"
echo "exit code: $? (non-zero is the guardrail working)"

echo
echo "== Policy after =="
stellar contract invoke --id "$CONTRACT_ID" --network testnet \
  --source-account "$AGENT_KEY" -- get_policy
