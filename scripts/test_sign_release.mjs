import { test } from 'node:test';
import assert from 'node:assert/strict';
import { generateKeyPairSync, createHash, verify } from 'node:crypto';
import { mkdtemp, writeFile, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { spawnSync } from 'node:child_process';
test('release sidecar binds archive metadata with external Ed25519 key', async () => {
    const dir = await mkdtemp(join(tmpdir(), 'omnihub-sign-'));
    try {
        const { privateKey, publicKey } = generateKeyPairSync('ed25519');
        const archive = join(dir, 'package.tar.gz');
        const key = join(dir, 'key.pem');
        await writeFile(key, privateKey.export({ type: 'pkcs8', format: 'pem' }), { mode: 0o600 });
        await writeFile(archive, 'sample package');
        const args = ['scripts/sign-release.mjs', archive, 'omnihub', '2.0.0', 'test-target', String(Math.floor(Date.now() / 1000) + 3600), key];
        assert.equal(spawnSync(process.execPath, args).status, 0);
        const envelope = JSON.parse(await readFile(archive + '.manifest.json', 'utf8'));
        const payload = Buffer.from(envelope.payload, 'base64');
        assert.ok(verify(null, payload, publicKey, Buffer.from(envelope.signature, 'base64')));
        assert.equal(JSON.parse(payload).sha256, createHash('sha256').update('sample package').digest('hex'));
        assert.equal(JSON.parse(payload).target, 'test-target');
        assert.notEqual(spawnSync(process.execPath, args).status, 0);
    }
    finally {
        await rm(dir, { recursive: true, force: true });
    }
});
