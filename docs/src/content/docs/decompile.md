---
title: Decompile Contracts
description: Turn a contract's WebAssembly back into Rust-like code with the Stellar Security Portal's decompiler.
---

The **Decompile** panel shows what a compiled contract does, as Rust-like code. It uses the Stellar Security Portal's decompiler (soroban-ret), the same one as the portal's Dev Tools page.

## Decompile a contract

1. Select **Decompile**.
2. Choose what to decompile:
   - **The last build**: the contract you built in this page with **Build**.
   - **A .wasm file** from your computer (up to 3 MB).
   - **A contract on the network**: its contract address (`C…`) on testnet or mainnet. The portal fetches the contract's WebAssembly itself.
3. Click **Decompile**.

The result has three views:

- **Rust**: the recovered code. Function bodies the decompiler couldn't recover are marked in the summary.
- **WAT**: the WebAssembly text format.
- **Summary**: the SDK version, the size and hash, the functions with their parameters and return types, and the contract's types.

Only the WebAssembly (or the contract address) goes to the portal. Your source code does not.

The decompiled code is an aid to reading a contract, not its source: names, comments and some structure are lost when a contract is compiled.

## In the portal

The portal's Dev Tools page has an **IDE** tab that shows this IDE in the page. There, sign-in opens in a small window of its own, because Google doesn't show its sign-in page inside another page; once you're signed in, the window closes and the IDE in the page is signed in too. **FULL SCREEN** in the header opens the IDE in a tab of its own. Use it for a browser wallet extension, which may not work inside the portal's page.

Only the portal's own pages (`stellarsecurityportal.com` and `www.stellarsecurityportal.com`) may show the IDE inside them. Browsers can only limit that to whole sites, not to one page, so any page on those two sites could show it, not only Dev Tools. No other site can.
