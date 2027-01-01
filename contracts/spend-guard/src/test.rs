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
    let vault = env.register(SpendGuard, (&owner, &agent, &token_addr, &LIMIT, &EXPIRY, &(10 * XLM), &(50 * XLM)));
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
        f.client.try_set_policy(&stranger, &XLM, &EXPIRY, &(10 * XLM), &(50 * XLM)),
        Err(Ok(Error::NotOwner))
    );
    assert_eq!(f.client.try_pause(&stranger), Err(Ok(Error::NotOwner)));
    assert_eq!(
        f.client.try_set_allowlist(&stranger, &f.dest, &true),
        Err(Ok(Error::NotOwner))
    );
    // The agent cannot raise its own limit.
    assert_eq!(
        f.client.try_set_policy(&f.agent, &(1_000 * XLM), &EXPIRY, &(10 * XLM), &(50 * XLM)),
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
        f.client.try_set_policy(&f.owner, &0, &EXPIRY, &(10 * XLM), &(50 * XLM)),
        Err(Ok(Error::InvalidLimit))
    );
}

#[test]
fn owner_can_raise_limit_and_extend_expiry() {
    let f = setup();
    f.client
        .set_policy(&f.owner, &(10 * XLM), &(EXPIRY + 50_000), &(10 * XLM), &(50 * XLM));
    let p = f.client.get_policy();
    assert_eq!(p.daily_limit, 10 * XLM);
    assert_eq!(p.expiry_ledger, EXPIRY + 50_000);
    f.client.request_spend(&f.agent, &f.dest, &(9 * XLM));
    assert_eq!(balance(&f, &f.dest), 9 * XLM);
}

#[test]
fn per_tx_cap_blocks_large_single_spend() {
    let f = setup();
    f.client.set_policy(&f.owner, &LIMIT, &EXPIRY, &(2 * XLM), &(50 * XLM));
    assert_eq!(f.client.try_request_spend(&f.agent, &f.dest, &(3 * XLM)), Err(Ok(Error::OverPerTxLimit)));
    f.client.request_spend(&f.agent, &f.dest, &(2 * XLM));
    assert_eq!(balance(&f, &f.dest), 2 * XLM);
}

#[test]
fn lifetime_cap_blocks_after_total_reached() {
    let f = setup();
    f.client.set_policy(&f.owner, &(10 * XLM), &EXPIRY, &(10 * XLM), &(3 * XLM));
    f.client.request_spend(&f.agent, &f.dest, &(3 * XLM));
    let p = f.client.get_policy();
    assert_eq!(p.total_spent, 3 * XLM);
    assert_eq!(p.lifetime_remaining, 0);
    assert_eq!(f.client.try_request_spend(&f.agent, &f.dest, &XLM), Err(Ok(Error::OverLifetimeLimit)));
}

#[test]
fn owner_withdraw_recovers_funds_agent_cannot() {
    let f = setup();
    assert_eq!(f.client.try_withdraw(&f.agent, &XLM), Err(Ok(Error::NotOwner)));
    f.client.withdraw(&f.owner, &(40 * XLM));
    assert_eq!(balance(&f, &f.owner), 40 * XLM);
    assert_eq!(balance(&f, &f.vault), 60 * XLM);
    assert_eq!(f.client.try_withdraw(&f.owner, &(61 * XLM)), Err(Ok(Error::InsufficientVaultBalance)));
}

#[test]
fn rotate_agent_revokes_old_agent() {
    let f = setup();
    let new_agent = Address::generate(&f.env);
    f.client.rotate_agent(&f.owner, &new_agent);
    assert_eq!(f.client.try_request_spend(&f.agent, &f.dest, &XLM), Err(Ok(Error::NotAgent)));
    f.client.request_spend(&new_agent, &f.dest, &XLM);
    assert_eq!(balance(&f, &f.dest), XLM);
}

#[test]
fn spend_above_vault_balance_is_typed_error() {
    let f = setup();
    f.client.withdraw(&f.owner, &(99 * XLM));
    assert_eq!(f.client.try_request_spend(&f.agent, &f.dest, &(2 * XLM)), Err(Ok(Error::InsufficientVaultBalance)));
}

#[test]
fn allowlist_full_duplicate_and_remove_non_member() {
    let f = setup();
    let mut first = f.dest.clone();
    for i in 0..MAX_ALLOWLIST {
        let d = Address::generate(&f.env);
        if i == 0 {
            first = d.clone();
        }
        f.client.set_allowlist(&f.owner, &d, &true);
    }
    assert_eq!(f.client.get_policy().allowlist_count, MAX_ALLOWLIST);
    let extra = Address::generate(&f.env);
    assert_eq!(
        f.client.try_set_allowlist(&f.owner, &extra, &true),
        Err(Ok(Error::AllowlistFull))
    );
    // Duplicate add / removing a non-member must not corrupt the count.
    f.client.set_allowlist(&f.owner, &first, &true);
    f.client.set_allowlist(&f.owner, &extra, &false);
    assert_eq!(f.client.get_policy().allowlist_count, MAX_ALLOWLIST);
}

#[test]
fn withdraw_invalid_amounts_and_non_owner_controls() {
    let f = setup();
    assert_eq!(f.client.try_withdraw(&f.owner, &0), Err(Ok(Error::InvalidAmount)));
    assert_eq!(f.client.try_withdraw(&f.owner, &-1), Err(Ok(Error::InvalidAmount)));
    let stranger = Address::generate(&f.env);
    assert_eq!(f.client.try_resume(&stranger), Err(Ok(Error::NotOwner)));
    assert_eq!(
        f.client.try_rotate_agent(&stranger, &stranger),
        Err(Ok(Error::NotOwner))
    );
    // Pause/resume are idempotent for the owner.
    f.client.resume(&f.owner);
    f.client.pause(&f.owner);
    f.client.pause(&f.owner);
    assert!(f.client.get_policy().paused);
    f.client.resume(&f.owner);
    assert!(!f.client.get_policy().paused);
}

#[test]
fn expiry_boundary_is_inclusive() {
    let f = setup();
    f.env.ledger().with_mut(|li| li.sequence_number = EXPIRY);
    f.client.request_spend(&f.agent, &f.dest, &XLM);
    f.env.ledger().with_mut(|li| li.sequence_number = EXPIRY + 1);
    assert_eq!(
        f.client.try_request_spend(&f.agent, &f.dest, &XLM),
        Err(Ok(Error::Expired))
    );
}

#[test]
fn set_policy_rejects_invalid_per_tx_and_lifetime() {
    let f = setup();
    assert_eq!(
        f.client.try_set_policy(&f.owner, &LIMIT, &EXPIRY, &0, &(50 * XLM)),
        Err(Ok(Error::InvalidLimit))
    );
    assert_eq!(
        f.client.try_set_policy(&f.owner, &LIMIT, &EXPIRY, &(10 * XLM), &-1),
        Err(Ok(Error::InvalidLimit))
    );
    // Failed updates leave the live policy untouched.
    let p = f.client.get_policy();
    assert_eq!(p.per_tx_limit, 10 * XLM);
    assert_eq!(p.lifetime_limit, 50 * XLM);
}

#[test]
fn lowering_daily_below_spent_blocks_until_window_reset() {
    let f = setup();
    f.client.request_spend(&f.agent, &f.dest, &(4 * XLM));
    f.client.set_policy(&f.owner, &(2 * XLM), &EXPIRY, &(10 * XLM), &(50 * XLM));
    let p = f.client.get_policy();
    assert_eq!(p.spent_today, 4 * XLM);
    assert_eq!(p.remaining_today, 0);
    assert_eq!(
        f.client.try_request_spend(&f.agent, &f.dest, &1),
        Err(Ok(Error::OverDailyLimit))
    );
    f.env
        .ledger()
        .with_mut(|li| li.sequence_number = START_LEDGER + LEDGERS_PER_DAY);
    f.client.request_spend(&f.agent, &f.dest, &(2 * XLM));
    // Lifetime total survives the window reset.
    assert_eq!(f.client.get_policy().total_spent, 6 * XLM);
}

#[test]
fn exact_cap_boundaries_and_huge_amount() {
    let f = setup();
    f.client.set_policy(&f.owner, &(5 * XLM), &EXPIRY, &(5 * XLM), &(5 * XLM));
    assert_eq!(
        f.client.try_request_spend(&f.agent, &f.dest, &i128::MAX),
        Err(Ok(Error::OverPerTxLimit))
    );
    // Exactly daily == per-tx == lifetime succeeds, then lifetime blocks.
    assert_eq!(f.client.request_spend(&f.agent, &f.dest, &(5 * XLM)), 0);
    f.env
        .ledger()
        .with_mut(|li| li.sequence_number = START_LEDGER + LEDGERS_PER_DAY);
    assert_eq!(
        f.client.try_request_spend(&f.agent, &f.dest, &1),
        Err(Ok(Error::OverLifetimeLimit))
    );
}

#[test]
fn multi_day_jump_resets_once_and_rotation_keeps_totals() {
    let f = setup();
    f.client.request_spend(&f.agent, &f.dest, &LIMIT);
    f.env.ledger().with_mut(|li| {
        li.sequence_number = START_LEDGER + LEDGERS_PER_DAY * 5
    });
    assert_eq!(f.client.get_policy().spent_today, 0);
    let new_agent = Address::generate(&f.env);
    f.client.rotate_agent(&f.owner, &new_agent);
    f.client.request_spend(&new_agent, &f.dest, &XLM);
    let p = f.client.get_policy();
    assert_eq!(p.agent, new_agent);
    assert_eq!(p.total_spent, LIMIT + XLM);
}
