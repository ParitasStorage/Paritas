// What the page of the hotspot (crates/paritasd/src/hotspot.html) does by hand, as
// browsers do it on pages with HTTPS only: against Node's own.
import assert from 'node:assert/strict';
import { createHash, createPublicKey, diffieHellman, generateKeyPairSync, randomBytes } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

const page = readFileSync(new URL('../../crates/paritasd/src/hotspot.html', import.meta.url), 'utf8');
const code = page.split('/* sealing */')[1].split('/* end */')[0];
const { sha256, x25519, seal, hexOf, bytesOf } = new Function(`'use strict'; ${code}; return { sha256, x25519, seal, hexOf, bytesOf };`)();

test('SHA-256', () => {
  for (const n of [0, 1, 3, 55, 56, 63, 64, 65, 119, 120, 1000]) {
    const data = randomBytes(n);
    assert.equal(hexOf(sha256(new Uint8Array(data))), createHash('sha256').update(data).digest('hex'), `${n} bytes`);
  }
});

test('X25519, as RFC 7748 has it', () => {
  const scalar = bytesOf('a546e36bf0527c9d3b16154b82465edd62144c0ac1fc5a18506a2244ba449ac4');
  const point = bytesOf('e6db6867583030db3594c1a424b15f7c726624ec26b3353b10a903a6d0ab1c4c');
  assert.equal(hexOf(x25519(scalar, point)), 'c3da55379de9c6908e94ea4df28d084f32eccf03491c71f754b4075577a28552');
});

test('a password is opened by who has the key, and by nobody who listens', () => {
  const server = generateKeyPairSync('x25519');
  const publicKey = server.publicKey.export({ type: 'spki', format: 'der' }).subarray(-32).toString('hex');
  for (const password of ['long enough', 'x'.repeat(63)]) {
    const sent = seal(password, publicKey, new Uint8Array(randomBytes(32)));
    assert.ok(!JSON.stringify(sent).includes(Buffer.from(password).toString('hex')));
    const spki = Buffer.concat([Buffer.from('302a300506032b656e032100', 'hex'), Buffer.from(sent.key, 'hex')]);
    const secret = diffieHellman({ privateKey: server.privateKey, publicKey: createPublicKey({ key: spki, type: 'spki', format: 'der' }) });
    const mixed = (...parts) => createHash('sha256').update(Buffer.concat([secret, ...parts.map((p) => Buffer.from(p))])).digest();
    const text = Buffer.from(sent.text, 'hex');
    assert.equal(mixed('paritas tag', text).toString('hex'), sent.tag);
    const masks = Buffer.concat([mixed('paritas 1'), mixed('paritas 2')]);
    const clear = text.map((b, i) => b ^ masks[i]);
    assert.equal(Buffer.from(clear.subarray(1, 1 + clear[0])).toString(), password);
  }
});

test('the page inserts text only, and asks nobody else for anything', () => {
  assert.doesNotMatch(page, /innerHTML|outerHTML|insertAdjacentHTML|document\.write|\beval\(/);
  assert.doesNotMatch(page, /(src|href)="(https?:)?\/\//);
});
