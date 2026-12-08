// Which functions of a contract only read, worked out from its WASM: the label next to each function
// in Explore. A contract can change data, or ask for a signature, only through the host functions it
// imports, so a function that can't reach one of those only reads.
//
// The label is a guide. What decides whether anything is signed is the simulation of the call itself
// (isReadOnlySimulation in explore.js).

// The host functions, by module and export name as in soroban-env-common's env.json. Anything not
// listed here might write.
const READING_HOST_MODULES = new Set(['x', 'i', 'm', 'v', 'b', 'c', 'p', 't']);
const READING_HOST_FUNCTIONS = new Set([
  // Ledger: look-ups, and keeping an entry alive, which doesn't change it.
  'l.0', 'l.1', 'l.7', 'l.8', 'l.9', 'l.a', 'l.b', 'l.c', 'l.d', 'l.f', 'l.g',
  // Address: conversions.
  'a.1', 'a.2', 'a.4', 'a.5', 'a.6', 'a.7', 'a.8',
]);
const WRITING_HOST_FUNCTIONS = new Set([
  // Ledger: put, delete, and creating or updating a contract.
  'l._', 'l.2', 'l.3', 'l.4', 'l.5', 'l.6', 'l.e', 'l.h', 'l.i', 'l.j',
  // Address: asking for a signature.
  'a._', 'a.0', 'a.3', 'a.9', 'a.a',
]);

// The functions of a Stellar asset's own contract that only read. It has no WASM.
const ASSET_CONTRACT_READS = new Set(['admin', 'allowance', 'authorized', 'balance', 'decimals', 'name', 'symbol']);

function assetContractAccess(name) {
  return ASSET_CONTRACT_READS.has(name) ? 'read' : 'write';
}

function hostFunctionAccess(module, name) {
  const id = `${module}.${name}`;
  if (READING_HOST_MODULES.has(module) || READING_HOST_FUNCTIONS.has(id)) return 'read';
  // A call to another contract ('d') could do anything.
  return WRITING_HOST_FUNCTIONS.has(id) ? 'write' : 'maybe';
}

function wasmReader(bytes) {
  let at = 0;
  const reader = {
    get at() { return at; },
    set at(value) { at = value; },
    byte() {
      if (at >= bytes.length) throw new Error('The WASM ends early.');
      return bytes[at++];
    },
    skip(count) { at += count; },
    // An unsigned LEB128 number.
    number() {
      let value = 0;
      for (let shift = 0; shift < 35; shift += 7) {
        const next = reader.byte();
        value += (next & 0x7f) * 2 ** shift;
        if (next < 0x80) return value;
      }
      throw new Error('A number in the WASM is too long.');
    },
    // A LEB128 number whose value doesn't matter.
    skipNumber() { while (reader.byte() >= 0x80); },
    text() {
      const length = reader.number();
      const value = new TextDecoder().decode(bytes.subarray(at, at + length));
      at += length;
      return value;
    },
    skipLimits() {
      const flags = reader.byte();
      reader.skipNumber();
      if (flags & 1) reader.skipNumber();
    },
  };
  return reader;
}

// The functions that one function's code calls. `indirect` is set when it calls through a table.
function wasmCalls(reader, end) {
  const calls = new Set();
  let indirect = false;
  for (let groups = reader.number(); groups > 0; groups -= 1) {
    reader.skipNumber();
    reader.byte();
  }
  while (reader.at < end) {
    const op = reader.byte();
    if (op === 0x10 || op === 0x12) { // call, return_call
      calls.add(reader.number());
    } else if (op === 0x11 || op === 0x13) { // call_indirect, return_call_indirect
      indirect = true;
      reader.skipNumber();
      reader.skipNumber();
    } else if (op >= 0x02 && op <= 0x04) { // block, loop, if
      reader.skipNumber();
    } else if (op === 0x0c || op === 0x0d || (op >= 0x20 && op <= 0x26) || op === 0xd0 || op === 0xd2) {
      reader.skipNumber(); // br, br_if; local.*, global.*, table.get/set; ref.null, ref.func
    } else if (op === 0x0e) { // br_table
      for (let targets = reader.number(); targets >= 0; targets -= 1) reader.skipNumber();
    } else if (op === 0x1c) { // select with types
      reader.skip(reader.number());
    } else if (op >= 0x28 && op <= 0x3e) { // loads and stores
      reader.skipNumber();
      reader.skipNumber();
    } else if (op === 0x3f || op === 0x40) { // memory.size, memory.grow
      reader.byte();
    } else if (op === 0x41 || op === 0x42) { // i32.const, i64.const
      reader.skipNumber();
    } else if (op === 0x43) { // f32.const
      reader.skip(4);
    } else if (op === 0x44) { // f64.const
      reader.skip(8);
    } else if (op === 0xfc) {
      const numbers = { 8: 2, 9: 1, 10: 2, 11: 1, 12: 2, 13: 1, 14: 2, 15: 1, 16: 1, 17: 1 };
      const sub = reader.number();
      if (sub > 17) throw new Error('An instruction in the WASM is not known.');
      for (let count = numbers[sub] || 0; count > 0; count -= 1) reader.skipNumber();
    } else if (!(op <= 0x01 || op === 0x05 || op === 0x0b || op === 0x0f || op === 0x1a || op === 0x1b
      || (op >= 0x45 && op <= 0xc4) || op === 0xd1)) {
      throw new Error('An instruction in the WASM is not known.');
    }
  }
  if (reader.at !== end) throw new Error('A function in the WASM ends in the wrong place.');
  return { calls, indirect };
}

// Maps each exported function to 'read', 'write' or 'maybe'. Null if the WASM can't be read.
function contractFunctionAccess(wasm) {
  try {
    const bytes = new Uint8Array(wasm);
    const reader = wasmReader(bytes);
    if ([0x00, 0x61, 0x73, 0x6d, 1, 0, 0, 0].some((byte) => reader.byte() !== byte)) return null;
    const imports = [];
    const bodies = [];
    const exports = new Map();
    while (reader.at < bytes.length) {
      const section = reader.byte();
      const size = reader.number();
      const end = reader.at + size;
      if (end > bytes.length) return null;
      if (section === 2) {
        for (let count = reader.number(); count > 0; count -= 1) {
          const module = reader.text();
          const name = reader.text();
          const kind = reader.byte();
          if (kind === 0) {
            reader.skipNumber();
            imports.push(hostFunctionAccess(module, name));
          } else if (kind === 1) {
            reader.byte();
            reader.skipLimits();
          } else if (kind === 2) {
            reader.skipLimits();
          } else if (kind === 3) {
            reader.skip(2);
          } else {
            return null;
          }
        }
      } else if (section === 7) {
        for (let count = reader.number(); count > 0; count -= 1) {
          const name = reader.text();
          const kind = reader.byte();
          const index = reader.number();
          if (kind === 0) exports.set(name, index);
        }
      } else if (section === 10) {
        for (let count = reader.number(); count > 0; count -= 1) {
          const bodySize = reader.number();
          bodies.push(wasmCalls(reader, reader.at + bodySize));
        }
      }
      reader.at = end;
    }

    const access = new Map();
    for (const [name, start] of exports) {
      const seen = new Set();
      const queue = [start];
      let result = 'read';
      while (queue.length) {
        const index = queue.pop();
        if (seen.has(index)) continue;
        seen.add(index);
        if (index < imports.length) {
          if (imports[index] === 'write') result = 'write';
          else if (imports[index] === 'maybe' && result === 'read') result = 'maybe';
          continue;
        }
        const body = bodies[index - imports.length];
        if (!body) return null;
        // Through a table it could reach anything, so it's no longer certain either way.
        if (body.indirect && result === 'read') result = 'maybe';
        queue.push(...body.calls);
      }
      access.set(name, result);
    }
    return access;
  } catch (error) {
    console.warn('Could not tell which functions only read:', error);
    return null;
  }
}
