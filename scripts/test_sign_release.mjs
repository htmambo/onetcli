import { test } from 'node:test';
import assert from 'node:assert/strict';
import { generateKeyPairSync, createHash, verify } from 'node:crypto';
import { mkdtemp, writeFile, readFile, readdir, rm, unlink } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { spawnSync } from 'node:child_process';

const tag = 'v2.0.0';
const expiry = String(Math.floor(Date.now() / 1000) + 3600);
const archives = [
    'omnihub-aarch64-apple-darwin.tar.gz',
    'omnihub-aarch64-apple-darwin.dmg',
    'omnihub-x86_64-apple-darwin.tar.gz',
    'omnihub-x86_64-apple-darwin.dmg',
    'omnihub-x86_64-unknown-linux-gnu.tar.gz',
    'omnihub-x86_64-pc-windows-msvc.zip',
];

function ephemeralKey() {
    const { privateKey, publicKey } = generateKeyPairSync('ed25519');
    return {
        pem: privateKey.export({ type: 'pkcs8', format: 'pem' }),
        publicKey: Buffer.from(publicKey.export({ format: 'jwk' }).x, 'base64url').toString('base64'),
    };
}

function run(args, { keys = '', pem = '', input } = {}) {
    return spawnSync(process.execPath, ['scripts/sign-release.mjs', ...args], {
        encoding: 'utf8',
        input,
        env: { ...process.env, OMNIHUB_RELEASE_PUBLIC_KEYS: keys, OMNIHUB_RELEASE_SIGNING_KEY: pem },
    });
}

async function releaseFixture(t) {
    const dir = await mkdtemp(join(tmpdir(), 'omnihub-release-'));
    t.after(() => rm(dir, { recursive: true, force: true }));
    await Promise.all(archives.map(archive => writeFile(join(dir, archive), archive)));
    const signer = ephemeralKey();
    const rotated = ephemeralKey();
    const keys = `${rotated.publicKey},${signer.publicKey}`;
    return {
        dir, keys,
        sign: (pem = signer.pem) => run(['sign-release', tag, dir, expiry], { keys, pem }),
        verify: () => run(['verify-release', tag, dir], { keys }),
    };
}

function success(result) {
    assert.equal(result.status, 0, result.stderr);
    return result.stdout;
}

function failure(result, reason) {
    assert.equal(result.status, 1, result.stderr);
    assert.match(result.stderr, reason);
}

test('formal configuration requires a matching release version and usable key encoding', () => {
    const { publicKey } = ephemeralKey();
    const input = JSON.stringify({ packages: [{ name: 'main', version: '2.0.0' }] });
    const check = (ref, keys) => run(['check-config', ref], { keys, input });
    assert.equal(success(check(tag, ' ' + publicKey + ' ')), 'version=2.0.0\npublic_keys=' + publicKey + '\n');
    failure(check('v2.0.1', publicKey), /does not match/);
    failure(check('v02.0.0', publicKey), /SemVer/);
    failure(check(tag, ''), /public key/);
    failure(check(tag, publicKey + ',invalid'), /public key/);
    failure(check(tag, publicKey.slice(0, -1)), /public key/);
});

test('formal release publishes exactly the required archives, sidecars and checksums', async t => {
    const fixture = await releaseFixture(t);
    success(fixture.sign());
    const verified = success(fixture.verify()).trim().split('\n');
    const names = [...archives, ...archives.map(archive => archive + '.manifest.json'), 'sha256sums.txt'];
    assert.deepEqual(verified.sort(), names.map(name => join(fixture.dir, name)).sort());
});

test('missing or unexpected build assets stop signing before a sidecar is written', async t => {
    const fixture = await releaseFixture(t);
    await unlink(join(fixture.dir, archives[0]));
    failure(fixture.sign(), /Missing.*aarch64/);
    assert.deepEqual((await readdir(fixture.dir)).sort(), archives.slice(1).sort());
    await writeFile(join(fixture.dir, archives[0]), archives[0]);
    await writeFile(join(fixture.dir, 'extra.zip'), 'unexpected');
    failure(fixture.sign(), /Unexpected.*extra[.]zip/);
});

test('formal signing rejects a key outside the embedded roots', async t => {
    const fixture = await releaseFixture(t);
    failure(fixture.sign(ephemeralKey().pem), /outside.*trust/);
    assert.deepEqual((await readdir(fixture.dir)).sort(), [...archives].sort());
});

test('publication requires a sidecar for every platform asset', async t => {
    const fixture = await releaseFixture(t);
    success(fixture.sign());
    await unlink(join(fixture.dir, archives[1] + '.manifest.json'));
    failure(fixture.verify(), /Missing.*dmg[.]manifest[.]json/);
});

test('publication rejects sidecars for a different release or signer', async t => {
    const trusted = ephemeralKey();
    const fixture = await releaseFixture(t);
    const archive = join(fixture.dir, archives[0]);
    const keyPath = join(fixture.dir, 'external.pem');
    const signWith = async (version, pem) => {
        await writeFile(keyPath, pem, { mode: 0o600 });
        success(run([archive, 'omnihub', version, 'aarch64-apple-darwin', expiry, keyPath]));
        await unlink(keyPath);
    };
    success(fixture.sign());
    const verifyRelease = () => run(['verify-release', tag, fixture.dir], {
        keys: fixture.keys + ',' + trusted.publicKey,
    });
    await unlink(archive + '.manifest.json');
    await signWith('2.0.1', trusted.pem);
    failure(verifyRelease(), /metadata mismatch/);
    await unlink(archive + '.manifest.json');
    await signWith('2.0.0', ephemeralKey().pem);
    failure(verifyRelease(), /Untrusted signature/);
});

test('publication rehashes assets after a prior successful verification', async t => {
    const fixture = await releaseFixture(t);
    success(fixture.sign());
    success(fixture.verify());
    await writeFile(join(fixture.dir, archives[0]), 'different archive bytes');
    failure(fixture.verify(), /metadata mismatch/);
});

test('publication rejects checksums that disagree with signed assets', async t => {
    const fixture = await releaseFixture(t);
    success(fixture.sign());
    await writeFile(join(fixture.dir, 'sha256sums.txt'), 'unexpected checksums');
    failure(fixture.verify(), /checksums mismatch/);
});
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
