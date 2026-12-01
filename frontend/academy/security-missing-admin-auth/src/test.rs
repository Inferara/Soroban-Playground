#![cfg(test)]
extern crate std;

use super::*;
use soroban_sdk::testutils::{Address as _, AuthorizedFunction, AuthorizedInvocation, MockAuth, MockAuthInvoke};
use soroban_sdk::{IntoVal, Symbol};

fn setup(env: &Env) -> (Address, Address, PriceFeedClient<'_>) {
    let admin = Address::generate(env);
    let id = env.register(PriceFeed, (admin.clone(), 100u32));
    (admin, id.clone(), PriceFeedClient::new(env, &id))
}

/// Lets `who` sign exactly one call: set_fee(fee) on this contract.
fn sign_set_fee(env: &Env, client: &PriceFeedClient, who: &Address, fee: u32) {
    env.mock_auths(&[MockAuth {
        address: who,
        invoke: &MockAuthInvoke {
            contract: &client.address,
            fn_name: "set_fee",
            args: (fee,).into_val(env),
            sub_invokes: &[],
        },
    }]);
}

#[test]
fn the_admin_can_change_the_fee() {
    let env = Env::default();
    let (admin, _, client) = setup(&env);

    sign_set_fee(&env, &client, &admin, 250);
    client.set_fee(&250);
    assert_eq!(client.fee(), 250);
}

#[test]
fn a_stranger_cannot_change_the_fee() {
    let env = Env::default();
    let (_, _, client) = setup(&env);
    let stranger = Address::generate(&env);

    // The stranger signs the call. It must still be refused: only the admin's signature counts.
    sign_set_fee(&env, &client, &stranger, 10_000);
    assert!(client.try_set_fee(&10_000).is_err(), "a stranger changed the fee");
    assert_eq!(client.fee(), 100);
}

#[test]
fn changing_the_fee_asks_for_the_admins_signature() {
    let env = Env::default();
    let (admin, id, client) = setup(&env);

    // mock_all_auths() accepts any signature, so a test using it alone passes even when the
    // contract never asks for one. Checking env.auths() shows whose signature was required.
    env.mock_all_auths();
    client.set_fee(&250);
    assert_eq!(
        env.auths(),
        std::vec![(
            admin,
            AuthorizedInvocation {
                function: AuthorizedFunction::Contract((id, Symbol::new(&env, "set_fee"), (250u32,).into_val(&env))),
                sub_invocations: std::vec![],
            }
        )]
    );
}

#[test]
fn the_fee_has_a_ceiling() {
    let env = Env::default();
    let (admin, _, client) = setup(&env);

    sign_set_fee(&env, &client, &admin, MAX_FEE + 1);
    assert_eq!(client.try_set_fee(&(MAX_FEE + 1)), Err(Ok(Error::FeeTooHigh)));
}
