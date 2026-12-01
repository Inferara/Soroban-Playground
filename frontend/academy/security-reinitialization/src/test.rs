#![cfg(test)]
extern crate std;

use super::*;
use soroban_sdk::testutils::Address as _;

fn setup(env: &Env) -> (Address, VaultClient<'_>) {
    env.mock_all_auths();
    let id = env.register(Vault, ());
    let client = VaultClient::new(env, &id);
    let admin = Address::generate(env);
    client.initialize(&admin, &1_000);
    (admin, client)
}

#[test]
fn the_first_initialize_sets_the_admin_and_reserve() {
    let env = Env::default();
    let (admin, client) = setup(&env);
    assert_eq!(client.admin(), admin);
    assert_eq!(client.reserve(), 1_000);
}

#[test]
fn a_second_initialize_is_refused() {
    let env = Env::default();
    let (admin, client) = setup(&env);
    let attacker = Address::generate(&env);

    // The attacker signs their own call, so require_auth() on the new admin passes. What
    // must stop them is that the vault is already set up.
    assert_eq!(client.try_initialize(&attacker, &0), Err(Ok(Error::AlreadyInitialized)));
    assert_eq!(client.admin(), admin, "the attacker took the admin role");
    assert_eq!(client.reserve(), 1_000);
}

#[test]
fn the_admin_can_still_pay_out() {
    let env = Env::default();
    let (_, client) = setup(&env);
    let to = Address::generate(&env);
    assert_eq!(client.pay_out(&to, &400), 600);
    assert_eq!(client.try_pay_out(&to, &601), Err(Ok(Error::NotEnoughReserve)));
}
