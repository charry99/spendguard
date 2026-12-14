#![cfg(test)]

use super::*;
use soroban_sdk::testutils::{Address as _, Ledger as _};
use soroban_sdk::{token, Address, Env};

const XLM: i128 = 10_000_000; // stroops per XLM
const LIMIT: i128 = 5 * XLM;
const START_LEDGER: u32 = 1_000_000;
const EXPIRY: u32 = START_LEDGER + 100_000;

struct Fixture {
    env: Env,
    client: SpendGuardClient<'static>,
    owner: Address,
    agent: Address,
    dest: Address,
    token_addr: Address,
    vault: Address,
}

fn setup() -> Fixture {
    let env = Env::default();
    env.mock_all_auths();
    env.ledger()
        .with_mut(|li| li.sequence_number = START_LEDGER);
    let owner = Address::generate(&env);
    let agent = Address::generate(&env);
    let dest = Address::generate(&env);
    let issuer = Address::generate(&env);
    let sac = env.register_stellar_asset_contract_v2(issuer);
    let token_addr = sac.address();
    let vault = env.register(SpendGuard, (&owner, &agent, &token_addr, &LIMIT, &EXPIRY));
    // Fund the vault with 100 test XLM, as an owner payment would.
    token::StellarAssetClient::new(&env, &token_addr).mint(&vault, &(100 * XLM));
    let client = SpendGuardClient::new(&env, &vault);
    Fixture {
        env,
        client,
        owner,
        agent,
        dest,
        token_addr,
        vault,
    }
}

fn balance(f: &Fixture, who: &Address) -> i128 {
    token::Client::new(&f.env, &f.token_addr).balance(who)
}

#[test]
fn spend_inside_limit_succeeds_and_moves_funds() {
    let f = setup();
    let remaining = f.client.request_spend(&f.agent, &f.dest, &(2 * XLM));
    assert_eq!(remaining, 3 * XLM);
    assert_eq!(balance(&f, &f.dest), 2 * XLM);
    assert_eq!(balance(&f, &f.vault), 98 * XLM);
    let p = f.client.get_policy();
    assert_eq!(p.spent_today, 2 * XLM);
    assert_eq!(p.remaining_today, 3 * XLM);
    assert_eq!(p.daily_limit, LIMIT);
    assert!(!p.paused);
}

#[test]
fn spend_over_limit_fails_and_moves_nothing() {
    let f = setup();
    let r = f.client.try_request_spend(&f.agent, &f.dest, &(LIMIT + 1));
    assert_eq!(r, Err(Ok(Error::OverDailyLimit)));
    assert_eq!(balance(&f, &f.dest), 0);
    assert_eq!(f.client.get_policy().spent_today, 0);
}

#[test]
fn second_spend_crossing_limit_fails() {
    let f = setup();
    f.client.request_spend(&f.agent, &f.dest, &(4 * XLM));
    let r = f.client.try_request_spend(&f.agent, &f.dest, &(2 * XLM));
    assert_eq!(r, Err(Ok(Error::OverDailyLimit)));
    // Exactly the remaining allowance still works.
    let remaining = f.client.request_spend(&f.agent, &f.dest, &XLM);
    assert_eq!(remaining, 0);
}

#[test]
fn paused_vault_blocks_spend_until_resumed() {
    let f = setup();
    f.client.pause(&f.owner);
    assert!(f.client.get_policy().paused);
    let r = f.client.try_request_spend(&f.agent, &f.dest, &XLM);
    assert_eq!(r, Err(Ok(Error::Paused)));
    f.client.resume(&f.owner);
    f.client.request_spend(&f.agent, &f.dest, &XLM);
    assert_eq!(balance(&f, &f.dest), XLM);
}

#[test]
fn expired_policy_blocks_spend() {
    let f = setup();
    f.env
        .ledger()
        .with_mut(|li| li.sequence_number = EXPIRY + 1);
    let r = f.client.try_request_spend(&f.agent, &f.dest, &XLM);
    assert_eq!(r, Err(Ok(Error::Expired)));
    assert_eq!(balance(&f, &f.dest), 0);
}

#[test]
fn non_allowlisted_destination_blocks_when_allowlist_set() {
    let f = setup();
    let allowed_dest = Address::generate(&f.env);
    f.client.set_allowlist(&f.owner, &allowed_dest, &true);
    assert!(f.client.is_allowlisted(&allowed_dest));
    assert!(!f.client.is_allowlisted(&f.dest));
    let r = f.client.try_request_spend(&f.agent, &f.dest, &XLM);
    assert_eq!(r, Err(Ok(Error::NotAllowlisted)));
    f.client.request_spend(&f.agent, &allowed_dest, &XLM);
    assert_eq!(balance(&f, &allowed_dest), XLM);
    // Removing the last entry re-opens any destination.
    f.client.set_allowlist(&f.owner, &allowed_dest, &false);
    assert_eq!(f.client.get_policy().allowlist_count, 0);
    f.client.request_spend(&f.agent, &f.dest, &XLM);
}

#[test]
fn non_agent_cannot_spend() {
    let f = setup();
    let stranger = Address::generate(&f.env);
    let r = f.client.try_request_spend(&stranger, &f.dest, &XLM);
    assert_eq!(r, Err(Ok(Error::NotAgent)));
    // The owner is not the agent either.
    let r = f.client.try_request_spend(&f.owner, &f.dest, &XLM);
    assert_eq!(r, Err(Ok(Error::NotAgent)));
}

#[test]
fn non_owner_cannot_change_policy_pause_or_allowlist() {
    let f = setup();
    let stranger = Address::generate(&f.env);
    assert_eq!(
        f.client.try_set_policy(&stranger, &XLM, &EXPIRY),
        Err(Ok(Error::NotOwner))
    );
    assert_eq!(f.client.try_pause(&stranger), Err(Ok(Error::NotOwner)));
    assert_eq!(
        f.client.try_set_allowlist(&stranger, &f.dest, &true),
        Err(Ok(Error::NotOwner))
    );
    // The agent cannot raise its own limit.
    assert_eq!(
        f.client.try_set_policy(&f.agent, &(1_000 * XLM), &EXPIRY),
        Err(Ok(Error::NotOwner))
    );
}

#[test]
fn window_reset_restores_allowance() {
    let f = setup();
    f.client.request_spend(&f.agent, &f.dest, &LIMIT);
    assert_eq!(f.client.get_policy().remaining_today, 0);
    // Advance one approximate day.
    f.env
        .ledger()
        .with_mut(|li| li.sequence_number = START_LEDGER + LEDGERS_PER_DAY);
    let p = f.client.get_policy();
    assert_eq!(p.spent_today, 0);
    assert_eq!(p.remaining_today, LIMIT);
    f.client.request_spend(&f.agent, &f.dest, &LIMIT);
    assert_eq!(balance(&f, &f.dest), 2 * LIMIT);
}

#[test]
fn invalid_amounts_and_limits_are_rejected() {
    let f = setup();
    assert_eq!(
        f.client.try_request_spend(&f.agent, &f.dest, &0),
        Err(Ok(Error::InvalidAmount))
    );
    assert_eq!(
        f.client.try_request_spend(&f.agent, &f.dest, &-5),
        Err(Ok(Error::InvalidAmount))
    );
    assert_eq!(
        f.client.try_set_policy(&f.owner, &0, &EXPIRY),
        Err(Ok(Error::InvalidLimit))
    );
}

#[test]
fn owner_can_raise_limit_and_extend_expiry() {
    let f = setup();
    f.client
        .set_policy(&f.owner, &(10 * XLM), &(EXPIRY + 50_000));
    let p = f.client.get_policy();
    assert_eq!(p.daily_limit, 10 * XLM);
    assert_eq!(p.expiry_ledger, EXPIRY + 50_000);
    f.client.request_spend(&f.agent, &f.dest, &(9 * XLM));
    assert_eq!(balance(&f, &f.dest), 9 * XLM);
}
