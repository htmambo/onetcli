#!/usr/bin/env node
// Usage: node scripts/sign-release.mjs package product version target expiry_epoch key.pem
import { createHash, createPrivateKey, createPublicKey, sign } from 'node:crypto';
import { createReadStream } from 'node:fs';
import { readFile, writeFile } from 'node:fs/promises';
const [archive, product, version, target, expiry, keyPath] = process.argv.slice(2);
if (!keyPath || !Number.isSafeInteger(Number(expiry)) || Number(expiry) <= Date.now() / 1000) {
    throw new Error('Usage: sign-release.mjs package product version target future_expiry_epoch external_key.pem');
}
const key = createPrivateKey(await readFile(keyPath));
if (key.asymmetricKeyType !== 'ed25519')
    throw new Error('Ed25519 key required');
const hash = createHash('sha256');
for await (const chunk of createReadStream(archive))
    hash.update(chunk);
const payload = Buffer.from(JSON.stringify({ schema: 1, product, version, target,
    sha256: hash.digest('hex'), expires_at: Number(expiry) }));
const envelope = { payload: payload.toString('base64'), signature: sign(null, payload, key).toString('base64') };
await writeFile(`${archive}.manifest.json`, JSON.stringify(envelope) + '\n', { flag: 'wx' });
const publicKey = createPublicKey(key).export({ format: 'jwk' });
console.log(`OMNIHUB_RELEASE_PUBLIC_KEYS=${Buffer.from(publicKey.x, 'base64url').toString('base64')}`);
