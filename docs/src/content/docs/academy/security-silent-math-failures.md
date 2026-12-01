---
title: "Security: Arithmetic That Fails Quietly"
description: How checked arithmetic followed by unwrap_or(0) turns impossible operations into silent state corruption, and how to return errors instead.
---

Rust's checked arithmetic (`checked_add`, `checked_sub`, `checked_mul`, `checked_div`) returns `None` when the result doesn't fit: an overflow, a negative balance, a division by zero. That is exactly the signal you want. The mistake is what comes next: `.unwrap_or(0)` throws the signal away and carries on with zero.

This lesson is built on a real audit finding on the [Stellar Security Portal](https://stellarsecurityportal.com): [Silent Handling Of Failures In Mathematical Operations With unwrap_or(0) Can Corrupt The Protocol State](https://stellarsecurityportal.com/vulnerability/773) (High, OctoLend, Runtime Verification). In that lending protocol, an underflowing time difference became zero and interest stopped accruing. An overflowing addition could reset a borrower's delegated balance to zero, and fee calculations that overflowed simply collected no fee.

## Start the lesson

1. Open **Academy** and select **Security: Arithmetic That Fails Quietly**.
2. Click **Open Course Material**, then run the tests from the **Test** panel.

## The contract

`Vault` tracks each user's balance and a total:

```rust
pub fn withdraw(env: Env, user: Address, amount: u128) -> Result<u128, Error> {
    user.require_auth();
    if amount == 0 {
        return Err(Error::InvalidAmount);
    }
    let balance = Self::balance(env.clone(), user.clone());
    let new_balance = balance.checked_sub(amount).unwrap_or(0);
    let total = Self::total(env.clone()).checked_sub(amount).unwrap_or(0);
    env.storage().persistent().set(&DataKey::Balance(user), &new_balance);
    env.storage().instance().set(&DataKey::Total, &total);
    Ok(amount)
}
```

Balances are `u128`, so a withdrawal larger than the balance makes `checked_sub` return `None`. `unwrap_or(0)` turns that into a balance of 0, and the function reports the full amount as paid: Bob, with 10, withdraws 1 000. The total shrinks by 1 000 too, so the books no longer add up. `deposit` has the same shape with `checked_add`: an overflow resets the balance to 0.

## What the tests show

- `withdrawing_more_than_the_balance_is_refused`: Bob has 10 and withdraws 1 000. The call succeeds, and the books no longer add up.
- `a_deposit_that_would_overflow_is_refused`: a deposit on top of `u128::MAX` overflows, `unwrap_or(0)` turns the balance into 0, and the call succeeds.

## Fix it

Compare against the balance explicitly, and turn every `None` into an error the caller sees:

```rust
pub fn deposit(env: Env, user: Address, amount: u128) -> Result<u128, Error> {
    user.require_auth();
    if amount == 0 {
        return Err(Error::InvalidAmount);
    }
    let balance = Self::balance(env.clone(), user.clone()).checked_add(amount).ok_or(Error::Overflow)?;
    let total = Self::total(env.clone()).checked_add(amount).ok_or(Error::Overflow)?;
    // ... store both, return the balance
}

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
    // ... store both, return the amount
}
```

When a contract function returns an error, Soroban rolls back everything the call wrote, so a failed withdrawal leaves every balance as it was. All three tests pass.

## Takeaways

- `checked_*` followed by `unwrap_or(0)`, `unwrap_or_default()` or `unwrap_or(some_value)` hides the failure checked arithmetic exists to report. Return an error instead (`ok_or(Error::...)?`), or panic if the state is truly impossible.
- Check business rules explicitly ("not more than you have") with their own error, rather than leaning on what the arithmetic happens to catch: with signed types, `checked_sub` wouldn't stop a balance from going negative at all.
- Keep `overflow-checks = true` in the release profile (the IDE's template has it), so plain `+` and `-` panic instead of wrapping.
- Test the edges on purpose: more than the balance, exactly the balance, and values near `u128::MAX`.
