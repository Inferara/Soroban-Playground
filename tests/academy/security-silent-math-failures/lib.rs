#![no_std]

//! Security lesson: arithmetic that fails quietly.
//!
//! `checked_sub` and `checked_add` return None when the result doesn't fit, which is the
//! right start. This vault then writes `.unwrap_or(0)`, turning every such failure into a
//! zero and carrying on. A withdrawal larger than the balance doesn't fail: it sets the
//! balance to 0 and pays out the full amount. The Stellar Security Portal lists real findings
//! like this, for example "Silent Handling Of Failures In Mathematical Operations With
//! unwrap_or(0) Can Corrupt The Protocol State" (High,
//! https://stellarsecurityportal.com/vulnerability/773).
//!
//! Your task: make the tests in src/test.rs pass without changing them.

use soroban_sdk::{contract, contracterror, contractimpl, contracttype, Address, Env};

#[contracttype]
#[derive(Clone)]
pub enum DataKey {
    Balance(Address),
    Total,
}

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum Error {
    InvalidAmount = 1,
    InsufficientBalance = 2,
    Overflow = 3,
}

#[contract]
pub struct Vault;

#[contractimpl]
impl Vault {
    pub fn balance(env: Env, user: Address) -> u128 {
        env.storage().persistent().get(&DataKey::Balance(user)).unwrap_or(0)
    }

    pub fn total(env: Env) -> u128 {
        env.storage().instance().get(&DataKey::Total).unwrap_or(0)
    }

    /// Records a deposit (here it only updates the books) and returns the new balance.
    pub fn deposit(env: Env, user: Address, amount: u128) -> Result<u128, Error> {
        user.require_auth();
        if amount == 0 {
            return Err(Error::InvalidAmount);
        }
        let balance = Self::balance(env.clone(), user.clone()).checked_add(amount).ok_or(Error::Overflow)?;
        let total = Self::total(env.clone()).checked_add(amount).ok_or(Error::Overflow)?;
        env.storage().persistent().set(&DataKey::Balance(user), &balance);
        env.storage().instance().set(&DataKey::Total, &total);
        Ok(balance)
    }

    /// Pays `amount` back to `user` and returns the amount paid.
    pub fn withdraw(env: Env, user: Address, amount: u128) -> Result<u128, Error> {
        user.require_auth();
        if amount == 0 {
            return Err(Error::InvalidAmount);
        }
        let balance = Self::balance(env.clone(), user.clone());
        if amount > balance {
            return Err(Error::InsufficientBalance);
        }
        let new_balance = balance - amount;
        let total = Self::total(env.clone()).checked_sub(amount).ok_or(Error::Overflow)?;
        env.storage().persistent().set(&DataKey::Balance(user), &new_balance);
        env.storage().instance().set(&DataKey::Total, &total);
        Ok(amount)
    }
}

#[cfg(test)]
mod test;
