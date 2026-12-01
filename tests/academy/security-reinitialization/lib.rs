#![no_std]

//! Security lesson: an initializer that can run twice.
//!
//! This vault is set up after deployment by calling `initialize`, which records the admin
//! who may move the vault's reserve. Nothing stops a second call, so anyone can call
//! `initialize` again, make themselves the admin and take the reserve. Audits of Stellar
//! contracts keep finding this, for example "Initialize bond_contract Again" (Critical,
//! https://stellarsecurityportal.com/vulnerability/73) and "Token can be re-initialized"
//! (High, https://stellarsecurityportal.com/vulnerability/309).
//!
//! Your task: make the tests in src/test.rs pass without changing them.

use soroban_sdk::{contract, contracterror, contractimpl, contracttype, Address, Env};

#[contracttype]
#[derive(Clone)]
pub enum DataKey {
    Admin,
    Reserve,
}

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum Error {
    AlreadyInitialized = 1,
    NotInitialized = 2,
    NotEnoughReserve = 3,
}

#[contract]
pub struct Vault;

#[contractimpl]
impl Vault {
    /// Sets the admin and the starting reserve. Meant to be called once, right after deployment.
    pub fn initialize(env: Env, admin: Address, reserve: i128) -> Result<(), Error> {
        if env.storage().instance().has(&DataKey::Admin) {
            return Err(Error::AlreadyInitialized);
        }
        admin.require_auth();
        env.storage().instance().set(&DataKey::Admin, &admin);
        env.storage().instance().set(&DataKey::Reserve, &reserve);
        Ok(())
    }

    pub fn admin(env: Env) -> Result<Address, Error> {
        env.storage().instance().get(&DataKey::Admin).ok_or(Error::NotInitialized)
    }

    pub fn reserve(env: Env) -> i128 {
        env.storage().instance().get(&DataKey::Reserve).unwrap_or(0)
    }

    /// Admin only: pay `amount` out of the reserve to `to` (here it only updates the books).
    pub fn pay_out(env: Env, to: Address, amount: i128) -> Result<i128, Error> {
        let admin = Self::admin(env.clone())?;
        admin.require_auth();
        let reserve = Self::reserve(env.clone());
        if amount <= 0 || amount > reserve {
            return Err(Error::NotEnoughReserve);
        }
        env.storage().instance().set(&DataKey::Reserve, &(reserve - amount));
        let _ = to;
        Ok(reserve - amount)
    }
}

#[cfg(test)]
mod test;
