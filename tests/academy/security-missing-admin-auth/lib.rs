#![no_std]

//! Security lesson: an admin-only setter that never checks the admin.
//!
//! A price feed charges consumers a fee for every read. Only the admin should be able to
//! change that fee, but `set_fee` doesn't check who is calling: anyone can set it to any
//! amount. This is the pattern behind real audit findings on the Stellar Security Portal,
//! for example "Missing admin authorization in set_invocation_costs_config() allows anyone
//! to set invocation costs" (https://stellarsecurityportal.com/vulnerability/735).
//!
//! Your task: make the tests in src/test.rs pass without changing them.

use soroban_sdk::{contract, contracterror, contractimpl, contracttype, Address, Env};

#[contracttype]
#[derive(Clone)]
pub enum DataKey {
    Admin,
    Fee,
}

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum Error {
    FeeTooHigh = 1,
}

/// The most a single read may cost, in stroops.
pub const MAX_FEE: u32 = 10_000;

#[contract]
pub struct PriceFeed;

#[contractimpl]
impl PriceFeed {
    /// Runs once, when the contract is deployed.
    pub fn __constructor(env: Env, admin: Address, fee: u32) {
        env.storage().instance().set(&DataKey::Admin, &admin);
        env.storage().instance().set(&DataKey::Fee, &fee);
    }

    pub fn admin(env: Env) -> Address {
        env.storage().instance().get(&DataKey::Admin).unwrap()
    }

    /// The fee every consumer pays per read.
    pub fn fee(env: Env) -> u32 {
        env.storage().instance().get(&DataKey::Fee).unwrap()
    }

    /// Admin only: change the fee.
    pub fn set_fee(env: Env, fee: u32) -> Result<(), Error> {
        let admin: Address = env.storage().instance().get(&DataKey::Admin).unwrap();
        admin.require_auth();
        if fee > MAX_FEE {
            return Err(Error::FeeTooHigh);
        }
        env.storage().instance().set(&DataKey::Fee, &fee);
        Ok(())
    }

    /// Admin only: hand the admin role to someone else. This one does check the caller.
    pub fn set_admin(env: Env, new_admin: Address) {
        let admin: Address = env.storage().instance().get(&DataKey::Admin).unwrap();
        admin.require_auth();
        env.storage().instance().set(&DataKey::Admin, &new_admin);
    }
}

#[cfg(test)]
mod test;
