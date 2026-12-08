// What a contract error from the network means, in plain words.

const HOST_ERRORS = {
  'WasmVm, InvalidAction': 'The contract panicked. Common causes are a number that is too large or too small, or a check in the code that failed.',
  'WasmVm, MissingValue': "The contract has no such function, or it doesn't take these arguments.",
  'Auth, InvalidAction': "The contract needs a signature that this call doesn't have. Check that the wallet is the one it expects.",
  'Storage, MissingValue': "The contract looked for data that isn't there. It may need to be initialized first.",
  'Storage, InvalidAction': "The contract's stored data has expired and needs to be restored.",
  'Budget, ExceededLimit': 'The call needs more computing power or memory than the network allows.',
};

// The sentence for an error message, or null when there's nothing to add to it. `errorName(code)`
// gives the name the contract has for one of its own errors, if it has one.
//
// An error that passes through several contracts is listed after the one the call ended with, so
// the first one counts.
function explainContractError(message, errorName = () => null) {
  const match = String(message).match(/Error\((\w+), (#?)(\w+)\)/);
  if (!match) return null;
  const [, type, isCode, code] = match;
  if (type === 'Contract' && isCode) {
    const name = errorName(Number(code));
    return `The contract refused the call with its error ${code}${name ? ` (${name})` : ''}.`;
  }
  return HOST_ERRORS[`${type}, ${code}`] || null;
}

if (typeof module !== 'undefined') module.exports = { explainContractError };
