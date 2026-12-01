#![cfg(test)]
extern crate std;

use super::*;
use soroban_sdk::testutils::Address as _;

fn setup(env: &Env) -> VaultClient<'_> {
    env.mock_all_auths();
    let id = env.register(Vault, ());
    VaultClient::new(env, &id)
}

#[test]
fn deposits_and_withdrawals_add_up() {
    let env = Env::default();
    let client = setup(&env);
    let alice = Address::generate(&env);
    let bob = Address::generate(&env);

    client.deposit(&alice, &100);
    client.deposit(&bob, &50);
    assert_eq!(client.withdraw(&alice, &30), 30);
    assert_eq!(client.balance(&alice), 70);
    assert_eq!(client.total(), 120);
}

#[test]
fn withdrawing_more_than_the_balance_is_refused() {
    let env = Env::default();
    let client = setup(&env);
    let alice = Address::generate(&env);
    let bob = Address::generate(&env);
    client.deposit(&alice, &1_000);
    client.deposit(&bob, &10);

    // Bob has 10. Taking 1 000 must fail, and leave every figure as it was.
    assert_eq!(client.try_withdraw(&bob, &1_000), Err(Ok(Error::InsufficientBalance)));
    assert_eq!(client.balance(&bob), 10);
    assert_eq!(client.total(), 1_010);
}

#[test]
fn a_deposit_that_would_overflow_is_refused() {
    let env = Env::default();
    let client = setup(&env);
    let alice = Address::generate(&env);
    client.deposit(&alice, &u128::MAX);

    // One more must not wrap the balance around to zero.
    assert_eq!(client.try_deposit(&alice, &1), Err(Ok(Error::Overflow)));
    assert_eq!(client.balance(&alice), u128::MAX);
}
