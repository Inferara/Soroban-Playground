// A contract with known problems, for checking that Scout really analyses contracts: the image
// build and verify.sh run Scout on it and require the findings listed in
// frontend/templates/scout-check/expected.txt. It is not offered to users as a template.
#![no_std]
use soroban_sdk::{contract, contractimpl, Address, BytesN, Env};

#[contract]
pub struct Vault;

#[contractimpl]
impl Vault {
    pub fn set(env: Env, who: Address, amount: i128) {
        env.storage().instance().set(&who, &amount);
    }

    // unsafe-unwrap
    pub fn get(env: Env, who: Address) -> i128 {
        env.storage().instance().get(&who).unwrap()
    }

    // divide-before-multiply
    pub fn ratio(a: u64, b: u64, c: u64) -> u64 {
        a / b * c
    }

    // unprotected-update-current-contract-wasm: anyone can replace the contract's code.
    #[allow(deprecated)]
    pub fn upgrade(env: Env, hash: BytesN<32>) {
        env.deployer().update_current_contract_wasm(hash);
    }
}
