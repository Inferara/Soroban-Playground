---
title: "Security: The Admin Check That Was Never There"
description: An admin-only setter that never asks for the admin's signature, why mock_all_auths() hides it, and how require_auth fixes it.
---

Most contracts have functions only one address should call: change a fee, pause trading, upgrade the code. On Soroban that rule is one line, `admin.require_auth()`. When that line is missing, the function is open to everyone, and nothing in the function's name or comments changes that.

This lesson is built on real audit findings published on the [Stellar Security Portal](https://stellarsecurityportal.com):

- [Missing admin authorization in set_invocation_costs_config() allows anyone to set invocation costs](https://stellarsecurityportal.com/vulnerability/735) (High, Reflector, Code4rena). The function's own comment says "Requires admin authorization", but the body only stores the new configuration. Anyone could raise the fee that every price consumer pays.
- [Unauthorized fee draining from flash loan receivers](https://stellarsecurityportal.com/vulnerability/807) (High, Alula, Halborn). A variant of the same mistake: `flash_loan` requires the caller's signature, but never the receiver's, whose tokens pay the fee. Once a receiver contract had approved the market to pull its tokens (an allowance, which flash loan receivers give so the loan and fee can be repaid), anyone could start flash loans against it and drain it fee by fee. The question is always whose signature the action needs, not just whether some signature was given.

## Start the lesson

1. Open **Academy** and select **Security: The Admin Check That Was Never There**.
2. Click **Open Course Material**. SoroPG creates a new workspace with the lesson's `src/lib.rs` and `src/test.rs`.
3. Run the tests from the **Test** panel.

## The contract

`PriceFeed` stores an admin and a per-read fee, both set by the constructor when the contract is deployed. It has two admin functions:

```rust
/// Admin only: change the fee.
pub fn set_fee(env: Env, fee: u32) -> Result<(), Error> {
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
```

`set_admin` loads the admin and requires its signature. `set_fee` validates its input carefully and still lets anyone call it.

## What the tests show

Two of the four tests fail on the code as shipped:

- `a_stranger_cannot_change_the_fee`: a random address signs a `set_fee` call (with `env.mock_auths`, which approves exactly that signature and nothing else), and the call goes through.
- `changing_the_fee_asks_for_the_admins_signature`: after a successful `set_fee`, `env.auths()` lists the signatures the call required. It's empty.

The second test is worth a closer look. Many contract tests start with `env.mock_all_auths()`, which approves every `require_auth` in the call. That is convenient, but it also means a test that only checks the result passes whether or not the contract asks for a signature. `env.auths()` records which addresses were actually asked to sign, so asserting on it catches a missing check.

## Fix it

Load the admin and require its signature before changing anything:

```rust
pub fn set_fee(env: Env, fee: u32) -> Result<(), Error> {
    let admin: Address = env.storage().instance().get(&DataKey::Admin).unwrap();
    admin.require_auth();
    if fee > MAX_FEE {
        return Err(Error::FeeTooHigh);
    }
    env.storage().instance().set(&DataKey::Fee, &fee);
    Ok(())
}
```

Run the tests again: all four pass. Don't edit `src/test.rs` to get there; the tests are the specification.

## Takeaways

- Every function that changes state on behalf of a role needs that role's `require_auth()`. Comments and names don't enforce anything.
- When a contract has several admin functions, compare them: the one without the check stands out.
- Test authorization explicitly: a stranger's signature must be refused, and `env.auths()` must show the admin's.
- Run Scout on the shipped code and on your fix. Static analysis helps, but a missing check on a function that only writes a number is a logic decision a tool can't always make for you.
