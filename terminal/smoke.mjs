// Run after cargo build --locked --release --target wasm32-unknown-unknown.
import assert from 'node:assert/strict'
import { readFile } from 'node:fs/promises'

const file = new URL('./target/wasm32-unknown-unknown/release/gridpnt_terminal.wasm', import.meta.url)
const { instance } = await WebAssembly.instantiate(await readFile(file), {})
const wasm = instance.exports
const frame = input => {
  const bytes = new TextEncoder().encode(JSON.stringify(input))
  const ptr = wasm.reserve_input(bytes.length)
  new Uint8Array(wasm.memory.buffer, ptr, bytes.length).set(bytes)
  const length = wasm.render_frame()
  const data = new Uint8Array(wasm.memory.buffer, wasm.output_ptr(), length)
  const result = JSON.parse(new TextDecoder().decode(data))
  assert(!result.error, result.error)
  return result
}
const key = (key, mods = 0) => frame({ key, mods })
const command = text => {
  for (const ch of ':' + text) key(ch)
  return key('Enter')
}
const text = view => view.runs.map(run => run[2]).join(' ')
const init = { tables: [{ name: 't"able', columns: ['id', 'name'] }] }
assert.match(text(frame({ init })), /t"able/)
assert.match(text(key('l')), /name/)
key('h')
assert.match(key('E').effect.text, /erDiagram/)
assert.match(text(key('a')), /available on desktop/)
key('Escape')
assert.deepEqual(key('Enter').effect, {type:'query', sql:'SELECT * FROM "t""able" LIMIT 100'})
assert.equal(frame({}).effect, null)
const result = {columns:['id', 'name'], rows:[[22,'Zed'],[3,'Zoë']], elapsed_ms:5}
assert.match(text(frame({ update:result })), /Zoë/)
key('Tab')
key('s')
assert.deepEqual(key('y').effect, {type:'clipboard', text:'3'})
const download = command('w out.csv').effect
assert.equal(download.type, 'download')
assert.equal(download.name, 'out.csv')
assert.match(download.text, /3,Zoë/)
key('f')
for (const ch of 'Zed') key(ch)
const filtered = text(key('Enter'))
assert.match(filtered, /Zed/)
assert.doesNotMatch(filtered, /Zoë/)
const list = "SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name"
assert.deepEqual(command(list).effect, {type:'query', sql:list})
assert.deepEqual(key('c',2).effect, {type:'cancel'})
assert.match(text(frame({update:{error:'cancelled'}})), /cancelled/)
assert.equal(command('DROP TABLE bad').effect, null)
assert.equal(command('SELECT 1; DELETE FROM t').effect, null)
assert.equal(command('EXPLAIN '.repeat(33)+'SELECT 1').effect, null)
assert.equal(command('SELECT 1').effect.type, 'query')
assert.match(text(frame({update:{columns:['id'], rows:[[1,2]]}})), /Unexpected column count/)
frame({cols:40,rows:12})
assert(key('q').quit)
console.log('Gridpnt terminal WASM smoke passed')
