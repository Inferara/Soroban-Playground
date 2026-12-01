---
title: "Security: Initialize Once"
description: An initializer anyone can call a second time, how to guard it, and why a constructor is the better design for new contracts.
---

Many Soroban contracts are deployed first and set up afterwards, by calling an `initialize` function that records the admin, the tokens involved or the starting parameters. If nothing stops a second call, anyone can run setup again with their own values: a new admin, a new fee receiver, a new oracle.

Audits of Stellar contracts keep finding this. On the [Stellar Security Portal](https://stellarsecurityportal.com):

- [Initialize bond_contract Again](https://stellarsecurityportal.com/vulnerability/73) (Critical, BondHive, CoinFabrik), and the same issue in the farm contract ([#74](https://stellarsecurityportal.com/vulnerability/74)).
- [Token can be re-initialized](https://stellarsecurityportal.com/vulnerability/309) (High, Wombat Exchange, Veridise).
- A related one: [It Is Possible To Front-Run The Initialization Of The Orchestrator Contract](https://stellarsecurityportal.com/vulnerability/618) (Medium, EquitX, Runtime Verification). Between deployment and the setup call, someone else can call `initialize` first.

## Start the lesson

1. Open **Academy** and select **Security: Initialize Once**.
2. Click **Open Course Material**, then run the tests from the **Test** panel.

## The contract

`Vault` keeps an admin and a reserve. The admin can pay out of the reserve:

```rust
/// Sets the admin and the starting reserve. Meant to be called once, right after deployment.
pub fn initialize(env: Env, admin: Address, reserve: i128) -> Result<(), Error> {
    admin.require_auth();
    env.storage().instance().set(&DataKey::Admin, &admin);
    env.storage().instance().set(&DataKey::Reserve, &reserve);
    Ok(())
}
```

The `require_auth()` looks reassuring, but it only checks that the new admin agrees to become admin. An attacker passes their own address and signs their own call.

## What the tests show

`a_second_initialize_is_refused` fails: the attacker's `initialize` succeeds, the attacker becomes the admin, and `pay_out` is theirs to call.

## Fix it: a guard

Refuse the call when the vault is already set up, before anything is written:

```rust
pub fn initialize(env: Env, admin: Address, reserve: i128) -> Result<(), Error> {
    if env.storage().instance().has(&DataKey::Admin) {
        return Err(Error::AlreadyInitialized);
    }
    admin.require_auth();
    env.storage().instance().set(&DataKey::Admin, &admin);
    env.storage().instance().set(&DataKey::Reserve, &reserve);
    Ok(())
}
```

All three tests pass. A failed contract call rolls back everything it wrote, but checking first keeps the rule easy to read: setup happens once.

## Better for new contracts: a constructor

Since protocol 22, a Soroban contract can have a `__constructor`. It runs exactly once, as part of the deployment itself, and can never be called again:

```rust
#[contractimpl]
impl Vault {
    pub fn __constructor(env: Env, admin: Address, reserve: i128) {
        env.storage().instance().set(&DataKey::Admin, &admin);
        env.storage().instance().set(&DataKey::Reserve, &reserve);
    }
}
```

That removes both problems at once: there is no `initialize` to call a second time, and no gap between deployment and setup for someone else to step into. In tests, pass the arguments when registering: `env.register(Vault, (admin.clone(), 1_000i128))`.

The guard is still the right fix for a contract that is already deployed with an `initialize` function, or for one that must be set up in a later step.

## Takeaways

- A setup function must refuse to run twice. `require_auth()` on the new admin doesn't prevent that.
- Check before writing, and return a clear error.
- For new contracts, prefer `__constructor`: one step, once, with no window for front-running.
