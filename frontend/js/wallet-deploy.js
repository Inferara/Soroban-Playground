// Setup Wallet Kit event listener for state updates
StellarWalletsKit.on(KitEventType.STATE_UPDATED, event => {
  if (event.payload.address) {
    walletKitAddress = event.payload.address;
    keypair = null;
    publicKey = walletKitAddress;
    updateWalletUi();
  } else {
    walletKitAddress = null;
    if (!keypair) {
      publicKey = null;
      updateWalletUi();
    }
  }
});

// Disconnects the browser wallet, if one is connected. If that fails, the wallet button goes on
// showing its address, so this says so.
async function disconnectBrowserWallet() {
  if (!walletKitAddress) return true;
  try {
    await StellarWalletsKit.disconnect();
  } catch (err) {
    console.error(err);
    await showMessage('Your browser wallet is still connected', 'Disconnect it in the wallet.');
    return false;
  }
  walletKitAddress = null;
  return true;
}

// Switches to a wallet kept in this browser. A connected browser wallet is disconnected, so only
// the one in use is shown.
async function switchToLocalWallet(newKeypair) {
  keypair = newKeypair;
  localStorage.setItem('secretKey', keypair.secret());
  publicKey = keypair.publicKey();
  updateWalletUi();
  await disconnectBrowserWallet();
}

// Resolves to true if the user agrees to lose this secret key.
function askToDeleteKey(secret, title, confirmLabel) {
  let address = 'Unknown';
  try {
    address = StellarSdk.Keypair.fromSecret(secret).publicKey();
  } catch (err) {
    console.error(err);
  }
  return askToConfirm({
    title,
    message: "Its secret key will be deleted. If you haven't saved a copy, the wallet and everything in it are lost forever.",
    details: [['Wallet', address]],
    confirmLabel,
    reveal: { buttonLabel: 'Export key first', label: 'Secret key', value: secret },
  });
}

// The browser keeps one secret key, so a new one overwrites it. The key can be there while an
// extension wallet is in use, too. Resolves to false if the user wants to keep it.
async function mayReplaceLocalWallet(newSecret = null) {
  const secret = localStorage.getItem('secretKey') || keypair?.secret();
  if (!secret || secret === newSecret) return true;
  return askToDeleteKey(secret, 'Replace the wallet in this browser?', 'Replace wallet');
}

document.querySelectorAll('.wallet-generate').forEach(button => {
  button.addEventListener('click', async () => {
    if (!await mayReplaceLocalWallet()) return;
    await switchToLocalWallet(StellarSdk.Keypair.random());
    showFundingStatus(20000);
    await Promise.allSettled([
      fundAddressOnNetwork(publicKey, 'TESTNET'),
      fundAddressOnNetwork(publicKey, 'FUTURENET'),
      fundAddressOnNetwork(publicKey, 'LOCAL'),
    ]);
  });
});

document.querySelectorAll('.wallet-load-secret').forEach(button => {
  button.addEventListener('click', async () => {
    const secretKey = await askForText({
      title: 'Import a wallet',
      label: 'Secret key',
      hint: "It's kept in this browser, so don't use a wallet with real funds.",
      confirmLabel: 'Import',
      secret: true,
      check: (text) => (StellarSdk.StrKey.isValidEd25519SecretSeed(text) ? '' : "That isn't a valid secret key."),
    });
    if (!secretKey) return;
    const imported = StellarSdk.Keypair.fromSecret(secretKey);
    if (!await mayReplaceLocalWallet(imported.secret())) return;
    await switchToLocalWallet(imported);
  });
});

document.querySelectorAll('.wallet-export-keys').forEach(button => {
  button.addEventListener('click', async () => {
    const secretKey = localStorage.getItem('secretKey');
    if (!secretKey) return showMessage('No secret key found');
    if (walletKitAddress && !keypair) return;
    keypair = StellarSdk.Keypair.fromSecret(secretKey);
    publicKey = keypair.publicKey();
    updateWalletUi();
    setWalletKeysHtml(`Public Key: ${publicKey}<br />Secret Key: ${secretKey}`);
  });
});

document.querySelectorAll('.wallet-fund').forEach(button => {
  button.addEventListener('click', async () => {
    if (!publicKey) {
      await showMessage('Connect a wallet first');
      return;
    }
    showFundingStatus(20000);
    await Promise.allSettled([
      fundAddressOnNetwork(publicKey, 'TESTNET'),
      fundAddressOnNetwork(publicKey, 'FUTURENET'),
      fundAddressOnNetwork(publicKey, 'LOCAL'),
    ]);
  });
});

document.querySelectorAll('.wallet-disconnect').forEach(button => {
  button.addEventListener('click', async () => {
    if (!publicKey) return;
    if (keypair) {
      const ok = await askToDeleteKey(keypair.secret(), 'Disconnect the wallet in this browser?', 'Disconnect');
      if (!ok) return;
      localStorage.removeItem('secretKey');
      keypair = null;
      // Normally none, but a browser wallet that couldn't be disconnected is in use again.
      publicKey = walletKitAddress;
      updateWalletUi();
      return;
    }
    if (walletKitAddress) {
      if (!await disconnectBrowserWallet()) return;
      publicKey = null;
      updateWalletUi();
    }
  });
});

async function signTransaction(preparedTx) {
  if (!publicKey) {
    document.getElementById('deploy-console').innerHTML += `Please connect or create a wallet first<br />`;
    return;
  }
  if (keypair) {
    preparedTx.sign(keypair);
    return preparedTx;
  } else {
    const xdr = preparedTx.toXDR();
    document.getElementById('deploy-console').innerHTML += 'Requesting signature from wallet...<br />';
    const { signedTxXdr } = await StellarWalletsKit.signTransaction(xdr, {
      networkPassphrase,
      address: publicKey
    });
    const signedTx = StellarSdk.TransactionBuilder.fromXDR(
      signedTxXdr,
      networkPassphrase,
    );
    return signedTx;
  }
}

document.getElementById('deploy-button').addEventListener('click', async () => {
  trackAnalyticsEvent('deploy_click', {
    network: getAnalyticsNetworkName(network),
  });
  document.getElementById('deploy-button').disabled = true;
  setTimeout(() => document.getElementById('deploy-button').disabled = false, 3000);
  document.getElementById('deploy-console').scrollIntoView({ behavior: 'smooth', block: 'nearest' });
  const input = document.createElement('input');
  input.type = 'file';
  input.accept = '.wasm';
  input.click();
  input.onchange = async () => {
    const file = input.files[0];
    if (!file) {
      document.getElementById('deploy-button').disabled = false;
      return;
    }
    const deployStartTime = performance.now();
    let deployStatus = 'failed';
    let deployFailureReason = '';
    let deployedContractAddress = '';
    const wasmBuffer = new Uint8Array(await file.arrayBuffer());
    try {
      const sourceAccount = await loadSourceAccount(publicKey);
      const op = StellarSdk.Operation.uploadContractWasm({ wasm: wasmBuffer });
      const tx = new StellarSdk.TransactionBuilder(sourceAccount, {
        fee: StellarSdk.BASE_FEE,
        networkPassphrase,
      }).addOperation(op).setTimeout(30).build();
      const preparedTx = await rpc.prepareTransaction(tx);
      const signedTx = await signTransaction(preparedTx);
      document.getElementById('deploy-console').innerHTML += 'Submitting transaction 1/2...<br />';
      let response = await rpc.sendTransaction(signedTx);
      const hash = response.hash;
      document.getElementById('deploy-console').innerHTML += `Transaction 1/2 Submitted (hash: ${hash}). Waiting for confirmation...<br />`;
      await new Promise((resolve) => setTimeout(resolve, 2000));
      while (true) {
        response = await rpc.getTransaction(hash); // violating code
        if (response.status !== 'NOT_FOUND') break;
        await new Promise((resolve) => setTimeout(resolve, 2000));
      }
      if (response.status === 'SUCCESS') {
        const wasmHash = response.returnValue.bytes();
        const salt = response.returnValue.hash;
        document.getElementById('deploy-console').innerHTML += `Success! WASM hash: ${wasmHash.toString('hex')}<br />`;
        const argsContainer = document.getElementById('args-container');
        const argRows = argsContainer.getElementsByClassName('arg-row');      
        const convertedArgs = [];
        for (let row of argRows) {
          const valueInput = row.querySelector('input[type="text"]');
          const typeSelect = row.querySelector('select');
          const value = valueInput.value.trim();
          const type = typeSelect.value;
          if (value === "") {
            throw new Error("One of the argument values is empty.");
          }
          convertedArgs.push(toScVal(value, type));
        }
        let op2;
        if (convertedArgs.length === 0) {
          op2 = StellarSdk.Operation.createCustomContract({
            wasmHash,
            address: StellarSdk.Address.fromString(publicKey),
            salt,
          });
        } else {
          op2 = StellarSdk.Operation.createCustomContract({
            wasmHash,
            address: StellarSdk.Address.fromString(publicKey),
            salt,
            constructorArgs: convertedArgs,
          });
        }
        const tx2 = new StellarSdk.TransactionBuilder(sourceAccount, {
          fee: StellarSdk.BASE_FEE,
          networkPassphrase
        }).addOperation(op2).setTimeout(30).build();
        const preparedTx2 = await rpc.prepareTransaction(tx2);
        const signedTx2 = await signTransaction(preparedTx2);
        document.getElementById('deploy-console').innerHTML += 'Submitting transaction 2/2 ...<br />';
        let response2 = await rpc.sendTransaction(signedTx2);
        const hash2 = response2.hash;
        document.getElementById('deploy-console').innerHTML += `Transaction 2/2 Submitted (hash: ${hash2}). Waiting for confirmation...<br />`;
        await new Promise((resolve) => setTimeout(resolve, 2000));
        while (true) {
          response2 = await rpc.getTransaction(hash2);
          if (response2.status !== 'NOT_FOUND') break;
          await new Promise((resolve) => setTimeout(resolve, 2000));
        }
        if (response2.status === 'SUCCESS') {
          const contractAddress = StellarSdk.StrKey.encodeContract(
            StellarSdk.Address.fromScAddress(
              response2.returnValue.address(),
            ).toBuffer(),
          );
        document.getElementById('deploy-console').innerHTML += `Contract Deployed!<br />
        Contract ID: ${contractAddress}<br />
        ${contractExplorerMarkup(contractAddress)}
        IDE Explorer: <a href="#" class="load-deployed-contract" data-contract="${contractAddress}">Load Contract</a><br />`;
          deployStatus = 'success';
          deployedContractAddress = contractAddress;
        } else {
          document.getElementById('deploy-console').innerHTML += 'Transaction 2/2 failed.<br />';
          deployFailureReason = 'create_contract_failed';
        }
      } else {
        document.getElementById('deploy-console').innerHTML += 'Transaction 1/2 failed.<br />';
        deployFailureReason = 'upload_wasm_failed';
      }
    } catch (err) {
      console.error(err);
      document.getElementById('deploy-console').innerHTML += 'Error: ' + err.message;
      deployFailureReason = 'error';
    } finally {
      document.getElementById('deploy-button').disabled = false;
      trackAnalyticsEvent('deployment_completed', {
        status: deployStatus,
        network: getAnalyticsNetworkName(network),
        duration_seconds: elapsedSeconds(deployStartTime),
        wasm_size_bytes: wasmBuffer.length,
        constructor_args_count: document.getElementById('args-container')?.getElementsByClassName('arg-row').length || 0,
        contract_id: deployedContractAddress || undefined,
        failure_reason: deployFailureReason || undefined,
      });
    }
  };
});

// "Load Contract" links in the deploy console (no inline handlers: the Content-Security-Policy
// runs scripts from files only).
document.addEventListener('click', (event) => {
  const link = event.target.closest?.('a.load-deployed-contract');
  if (!link) return;
  event.preventDefault();
  loadContract(link.dataset.contract);
});
