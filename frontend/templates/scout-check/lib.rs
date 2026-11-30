// A contract with known problems, for checking that Scout really analyses contracts: the image
// build and verify.sh run Scout on it and require the findings listed in
// frontend/templates/scout-check/expected.txt. It is not offered to users as a template.
// verify.sh sends it through the IDE's own endpoint, so it must pass the IDE's checks on submitted
// code (a unit test in src/docker.rs makes sure): no word from that list, not even in a comment.
#![no_std]
use soroban_sdk::{contract, contractimpl, Address, BytesN, Env};

#[contract]
pub struct Vault;

#[contractimpl]
impl Vault {
    pub fn set(env: Env, who: Address, amount: i128) {
        env.storage().instance().set(&who, &amount);
    }

    // Finding: an unwrap() on a storage read.
    pub fn get(env: Env, who: Address) -> i128 {
        env.storage().instance().get(&who).unwrap()
    }

    // Finding: division before multiplication.
    pub fn ratio(a: u64, b: u64, c: u64) -> u64 {
        a / b * c
    }

    // Finding: anyone can replace the contract's code (no access control on the upgrade).
    #[allow(deprecated)]
    pub fn upgrade(env: Env, hash: BytesN<32>) {
        env.deployer().update_current_contract_wasm(hash);
    }
}
