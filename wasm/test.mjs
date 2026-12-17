// Run with node wasm/test.mjs path/to/lab.wasm
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
const {instance,module} = await WebAssembly.instantiate(readFileSync(process.argv[2]), {});
assert.deepEqual(WebAssembly.Module.imports(module), []);
const {clear,push,run,get} = instance.exports;
function evaluate(text) {
    clear();
    for (const byte of new TextEncoder().encode(text)) push(byte);
    const bytes = new Uint8Array(run());
    for(let i=0;i<bytes.length;i++)bytes[i]=get(i);
    return new TextDecoder('utf-8',{fatal:true}).decode(bytes);
}
assert.match(evaluate('α'.repeat(2049)),/exceeds/);
clear();
push(256);
assert.match(String.fromCharCode(...Array.from({length:run()},(_,i)=>get(i))),/Invalid/);
assert.match(evaluate("SELECT 'café';"),/Allowed/);
assert.match(evaluate('DELETE FROM gemma;'),/Refused[\s\S]*WHERE/);
assert.match(evaluate('SELECT 1; SELECT 2;'),/Multiple/);
assert.match(evaluate('EXPLAIN '.repeat(100)),/Too many/);
console.log(evaluate('SELECT run, ttft_s FROM gemma;'));
