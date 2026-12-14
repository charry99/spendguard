#![no_std]
//! SpendGuard — spending limits for AI agents on Stellar.
//!
//! An owner funds this Soroban vault with native XLM (through its Stellar
//! Asset Contract) and sets a policy for one AI agent: a daily limit, an
//! expiry ledger, and an optional allowlist of destination accounts. The
//! agent can request payments only inside that policy. The contract blocks
//! anything over the limit, after expiry, to a non-allowlisted destination,
//! or while paused — with typed errors, so a blocked attempt lands on-chain
//! as a failed transaction the owner can inspect.
//!
//! Honest limits (testnet prototype, not audited, do not use with real
//! funds): one asset (native XLM), one agent per vault, and the "day" window
//! is a ledger-sequence approximation (17,280 ledgers at ~5s per ledger),
//! not a calendar day.

use soroban_sdk::{
    contract, contracterror, contractevent, contractimpl, contracttype, token, Address, Env,
};

/// Ledgers per approximate day: 86,400s / ~5s per ledger.
const LEDGERS_PER_DAY: u32 = 17_280;
/// Hard cap on allowlist entries, so policy state stays small and bounded.
const MAX_ALLOWLIST: u32 = 16;
/// Instance TTL bump: extend when below ~30 days, out to ~60 days of ledgers.
const TTL_THRESHOLD: u32 = 518_400;
const TTL_EXTEND_TO: u32 = 1_036_800;

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum Error {
    Paused = 1,
    Expired = 2,
    OverDailyLimit = 3,
    NotAllowlisted = 4,
    NotAgent = 5,
    NotOwner = 6,
    InvalidAmount = 7,
    InvalidLimit = 8,
    AllowlistFull = 9,
    OverPerTxLimit = 10,
    OverLifetimeLimit = 11,
    InsufficientVaultBalance = 12,
}

#[contracttype]
#[derive(Clone)]
pub enum DataKey {
    Owner,
    Agent,
    Token,
    DailyLimit,
    SpentToday,
    WindowStartLedger,
    ExpiryLedger,
    Paused,
    Allowlist(Address),
    AllowlistCount,
    PerTxLimit,
    LifetimeLimit,
    TotalSpent,
}

/// Read-only policy view returned to frontends and the agent.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Policy {
    pub owner: Address,
    pub agent: Address,
    pub token: Address,
    pub daily_limit: i128,
    pub spent_today: i128,
    pub remaining_today: i128,
    pub window_start_ledger: u32,
    pub expiry_ledger: u32,
    pub paused: bool,
    pub allowlist_count: u32,
    pub per_tx_limit: i128,
    pub lifetime_limit: i128,
    pub total_spent: i128,
    pub lifetime_remaining: i128,
}

#[contractevent]
pub struct Spend {
    #[topic]
    pub dest: Address,
    pub amount: i128,
    pub remaining_today: i128,
}

#[contractevent]
pub struct PolicyChanged {
    pub daily_limit: i128,
    pub expiry_ledger: u32,
}

#[contractevent]
pub struct AllowlistChanged {
    #[topic]
    pub dest: Address,
    pub allowed: bool,
}

#[contractevent]
pub struct PauseChanged {
    pub paused: bool,
}

#[contractevent]
pub struct AgentRotated {
    pub new_agent: Address,
}

#[contractevent]
pub struct Withdrawn {
    pub amount: i128,
}

#[contract]
pub struct SpendGuard;

#[contractimpl]
impl SpendGuard {
    /// Create a vault. `token` is the Stellar Asset Contract for native XLM
    /// on the target network. Fund the vault afterwards with a normal
    /// payment of XLM to the contract address; there is no deposit function.
    pub fn __constructor(
        env: Env,
        owner: Address,
        agent: Address,
        token: Address,
        daily_limit: i128,
        expiry_ledger: u32,
        per_tx_limit: i128,
        lifetime_limit: i128,
    ) {
        if daily_limit <= 0 || per_tx_limit <= 0 || lifetime_limit <= 0 {
            panic!("limits must be positive");
        }
        let s = env.storage().instance();
        s.set(&DataKey::Owner, &owner);
        s.set(&DataKey::Agent, &agent);
        s.set(&DataKey::Token, &token);
        s.set(&DataKey::DailyLimit, &daily_limit);
        s.set(&DataKey::SpentToday, &0i128);
        s.set(&DataKey::WindowStartLedger, &env.ledger().sequence());
        s.set(&DataKey::ExpiryLedger, &expiry_ledger);
        s.set(&DataKey::Paused, &false);
        s.set(&DataKey::AllowlistCount, &0u32);
        s.set(&DataKey::PerTxLimit, &per_tx_limit);
        s.set(&DataKey::LifetimeLimit, &lifetime_limit);
        s.set(&DataKey::TotalSpent, &0i128);
        bump_ttl(&env);
    }

    /// Owner only: change the daily limit and/or expiry. Does not reset
    /// `spent_today`; lowering the limit below what was already spent simply
    /// leaves zero remaining until the window rolls over.
    pub fn set_policy(
        env: Env,
        caller: Address,
        daily_limit: i128,
        expiry_ledger: u32,
        per_tx_limit: i128,
        lifetime_limit: i128,
    ) -> Result<(), Error> {
        require_owner(&env, &caller)?;
        if daily_limit <= 0 || per_tx_limit <= 0 || lifetime_limit <= 0 {
            return Err(Error::InvalidLimit);
        }
        let s = env.storage().instance();
        s.set(&DataKey::DailyLimit, &daily_limit);
        s.set(&DataKey::ExpiryLedger, &expiry_ledger);
        s.set(&DataKey::PerTxLimit, &per_tx_limit);
        s.set(&DataKey::LifetimeLimit, &lifetime_limit);
        bump_ttl(&env);
        PolicyChanged {
            daily_limit,
            expiry_ledger,
        }
        .publish(&env);
        Ok(())
    }

    /// Owner only: add or remove a destination from the allowlist. While the
    /// allowlist is non-empty, the agent may pay only listed destinations.
    /// An empty allowlist means any destination is allowed (limit, expiry,
    /// and pause still apply).
    pub fn set_allowlist(
        env: Env,
        caller: Address,
        dest: Address,
        allowed: bool,
    ) -> Result<(), Error> {
        require_owner(&env, &caller)?;
        let s = env.storage().instance();
        let key = DataKey::Allowlist(dest.clone());
        let current: bool = s.get(&key).unwrap_or(false);
        if current != allowed {
            let count: u32 = s.get(&DataKey::AllowlistCount).unwrap_or(0);
            if allowed {
                if count >= MAX_ALLOWLIST {
                    return Err(Error::AllowlistFull);
                }
                s.set(&DataKey::AllowlistCount, &(count + 1));
            } else {
                s.set(&DataKey::AllowlistCount, &count.saturating_sub(1));
            }
            s.set(&key, &allowed);
        }
        bump_ttl(&env);
        AllowlistChanged { dest, allowed }.publish(&env);
        Ok(())
    }

    /// Owner only: pause the vault. Every spend is blocked while paused.
    pub fn pause(env: Env, caller: Address) -> Result<(), Error> {
        require_owner(&env, &caller)?;
        env.storage().instance().set(&DataKey::Paused, &true);
        bump_ttl(&env);
        PauseChanged { paused: true }.publish(&env);
        Ok(())
    }

    /// Owner only: resume a paused vault.
    pub fn resume(env: Env, caller: Address) -> Result<(), Error> {
        require_owner(&env, &caller)?;
        env.storage().instance().set(&DataKey::Paused, &false);
        bump_ttl(&env);
        PauseChanged { paused: false }.publish(&env);
        Ok(())
    }

    /// Owner only: rotate the agent address (compromised agent recovery).
    pub fn rotate_agent(env: Env, caller: Address, new_agent: Address) -> Result<(), Error> {
        require_owner(&env, &caller)?;
        env.storage().instance().set(&DataKey::Agent, &new_agent);
        bump_ttl(&env);
        AgentRotated { new_agent }.publish(&env);
        Ok(())
    }

    /// Owner only: withdraw vault funds back to the owner (recovery / shutdown).
    pub fn withdraw(env: Env, caller: Address, amount: i128) -> Result<(), Error> {
        require_owner(&env, &caller)?;
        if amount <= 0 {
            return Err(Error::InvalidAmount);
        }
        let s = env.storage().instance();
        let token_addr: Address = s.get(&DataKey::Token).unwrap();
        let client = token::Client::new(&env, &token_addr);
        if client.balance(&env.current_contract_address()) < amount {
            return Err(Error::InsufficientVaultBalance);
        }
        let owner: Address = s.get(&DataKey::Owner).unwrap();
        client.transfer(&env.current_contract_address(), &owner, &amount);
        bump_ttl(&env);
        Withdrawn { amount }.publish(&env);
        Ok(())
    }

    /// Agent only: request a payment of `amount` stroops to `dest`.
    /// Checks, in order: caller is the agent, not paused, not expired,
    /// amount positive, destination allowlisted (when an allowlist exists),
    /// and within the remaining daily allowance after any window rollover.
    /// On success the vault transfers XLM to `dest`, emits `Spend`, and
    /// returns the remaining allowance. On any violation it returns a typed
    /// error and moves nothing.
    pub fn request_spend(
        env: Env,
        caller: Address,
        dest: Address,
        amount: i128,
    ) -> Result<i128, Error> {
        caller.require_auth();
        let s = env.storage().instance();
        let agent: Address = s.get(&DataKey::Agent).unwrap();
        if caller != agent {
            return Err(Error::NotAgent);
        }
        if s.get::<_, bool>(&DataKey::Paused).unwrap_or(false) {
            return Err(Error::Paused);
        }
        let now = env.ledger().sequence();
        let expiry: u32 = s.get(&DataKey::ExpiryLedger).unwrap();
        if now > expiry {
            return Err(Error::Expired);
        }
        if amount <= 0 {
            return Err(Error::InvalidAmount);
        }
        let per_tx: i128 = s.get(&DataKey::PerTxLimit).unwrap_or(i128::MAX);
        if amount > per_tx {
            return Err(Error::OverPerTxLimit);
        }
        let total_spent: i128 = s.get(&DataKey::TotalSpent).unwrap_or(0);
        let lifetime: i128 = s.get(&DataKey::LifetimeLimit).unwrap_or(i128::MAX);
        if total_spent.saturating_add(amount) > lifetime {
            return Err(Error::OverLifetimeLimit);
        }
        let allowlist_count: u32 = s.get(&DataKey::AllowlistCount).unwrap_or(0);
        if allowlist_count > 0 {
            let allowed: bool = s.get(&DataKey::Allowlist(dest.clone())).unwrap_or(false);
            if !allowed {
                return Err(Error::NotAllowlisted);
            }
        }
        // Roll the daily window if it has elapsed.
        let window_start: u32 = s.get(&DataKey::WindowStartLedger).unwrap();
        let mut spent: i128 = s.get(&DataKey::SpentToday).unwrap_or(0);
        if now >= window_start.saturating_add(LEDGERS_PER_DAY) {
            spent = 0;
            s.set(&DataKey::WindowStartLedger, &now);
        }
        let limit: i128 = s.get(&DataKey::DailyLimit).unwrap();
        if spent.saturating_add(amount) > limit {
            return Err(Error::OverDailyLimit);
        }
        let token_addr: Address = s.get(&DataKey::Token).unwrap();
        let token_client = token::Client::new(&env, &token_addr);
        if token_client.balance(&env.current_contract_address()) < amount {
            return Err(Error::InsufficientVaultBalance);
        }
        token_client.transfer(
            &env.current_contract_address(),
            &dest,
            &amount,
        );
        spent += amount;
        s.set(&DataKey::SpentToday, &spent);
        s.set(&DataKey::TotalSpent, &(total_spent + amount));
        bump_ttl(&env);
        let remaining = limit - spent;
        Spend {
            dest,
            amount,
            remaining_today: remaining,
        }
        .publish(&env);
        Ok(remaining)
    }

    /// Read-only: current policy, with `spent_today`/`remaining_today`
    /// already adjusted for a window that has elapsed but not yet rolled.
    pub fn get_policy(env: Env) -> Policy {
        let s = env.storage().instance();
        let limit: i128 = s.get(&DataKey::DailyLimit).unwrap_or(0);
        let window_start: u32 = s.get(&DataKey::WindowStartLedger).unwrap_or(0);
        let now = env.ledger().sequence();
        let spent = if now >= window_start.saturating_add(LEDGERS_PER_DAY) {
            0
        } else {
            s.get(&DataKey::SpentToday).unwrap_or(0)
        };
        Policy {
            owner: s.get(&DataKey::Owner).unwrap(),
            agent: s.get(&DataKey::Agent).unwrap(),
            token: s.get(&DataKey::Token).unwrap(),
            daily_limit: limit,
            spent_today: spent,
            remaining_today: if limit > spent { limit - spent } else { 0 },
            window_start_ledger: window_start,
            expiry_ledger: s.get(&DataKey::ExpiryLedger).unwrap_or(0),
            paused: s.get(&DataKey::Paused).unwrap_or(false),
            allowlist_count: s.get(&DataKey::AllowlistCount).unwrap_or(0),
            per_tx_limit: s.get(&DataKey::PerTxLimit).unwrap_or(0),
            lifetime_limit: s.get(&DataKey::LifetimeLimit).unwrap_or(0),
            total_spent: s.get(&DataKey::TotalSpent).unwrap_or(0),
            lifetime_remaining: {
                let lt: i128 = s.get(&DataKey::LifetimeLimit).unwrap_or(0);
                let ts: i128 = s.get(&DataKey::TotalSpent).unwrap_or(0);
                if lt > ts { lt - ts } else { 0 }
            },
        }
    }

    /// Read-only: is `dest` on the allowlist?
    pub fn is_allowlisted(env: Env, dest: Address) -> bool {
        env.storage()
            .instance()
            .get(&DataKey::Allowlist(dest))
            .unwrap_or(false)
    }
}

fn require_owner(env: &Env, caller: &Address) -> Result<(), Error> {
    caller.require_auth();
    let owner: Address = env.storage().instance().get(&DataKey::Owner).unwrap();
    if *caller != owner {
        return Err(Error::NotOwner);
    }
    Ok(())
}

fn bump_ttl(env: &Env) {
    env.storage()
        .instance()
        .extend_ttl(TTL_THRESHOLD, TTL_EXTEND_TO);
}

mod test;
