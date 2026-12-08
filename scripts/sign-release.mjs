#!/usr/bin/env node
import { createHash, createPrivateKey, createPublicKey, sign, verify } from 'node:crypto';
import { createReadStream, readFileSync } from 'node:fs';
import { lstat, readFile, readdir, writeFile } from 'node:fs/promises';
import { join } from 'node:path';

const PRODUCT = 'omnihub';
const SCHEMA = 1;
const CHECKSUM_FILE = 'sha256sums.txt';
const SIDECAR_SUFFIX = '.manifest.json';
const PUBLIC_KEY_BYTES = 32;
const SIGNATURE_BYTES = 64;
const MAX_ARCHIVE_BYTES = 2 * 1024 ** 3;
const MAX_METADATA_BYTES = 64 * 1024;
const VERSION_TAG = /^v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(?:-([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?$/;

const RELEASE_ARCHIVES = new Map([
    ['omnihub-aarch64-apple-darwin.tar.gz', 'aarch64-apple-darwin'],
    ['omnihub-aarch64-apple-darwin.dmg', 'aarch64-apple-darwin'],
    ['omnihub-x86_64-apple-darwin.tar.gz', 'x86_64-apple-darwin'],
    ['omnihub-x86_64-apple-darwin.dmg', 'x86_64-apple-darwin'],
    ['omnihub-x86_64-unknown-linux-gnu.tar.gz', 'x86_64-unknown-linux-gnu'],
    ['omnihub-x86_64-pc-windows-msvc.zip', 'x86_64-pc-windows-msvc'],
]);

function releaseVersion(tag) {
    const match = VERSION_TAG.exec(tag);
    if (!match || match[0] !== tag || match[4]?.split('.').some(part => /^0[0-9]+$/.test(part))) {
        throw new Error('Release tag must be v followed by a SemVer version');
    }
    return tag.slice(1);
}

function unixTime() {
    return Math.floor(Date.now() / 1000);
}

function futureExpiry(value) {
    const expiry = Number(value);
    if (!Number.isSafeInteger(expiry) || expiry <= unixTime()) {
        throw new Error('Signature expiry must be a future Unix timestamp');
    }
    return expiry;
}

function base64(value) {
    if (typeof value !== 'string') throw new Error('Invalid base64 value');
    const bytes = Buffer.from(value, 'base64');
    if (bytes.toString('base64') !== value) throw new Error('Invalid base64 encoding');
    return bytes;
}

function trustedKeys() {
    const keys = (process.env.OMNIHUB_RELEASE_PUBLIC_KEYS ?? '').split(',');
    return keys.map((entry, index) => {
        try {
            const encoded = entry.trim();
            const bytes = base64(encoded);
            if (bytes.length !== PUBLIC_KEY_BYTES) throw new Error();
            const key = createPublicKey({ key: { kty: 'OKP', crv: 'Ed25519', x: bytes.toString('base64url') }, format: 'jwk' });
            return { encoded, key };
        } catch {
            throw new Error('Invalid Ed25519 release public key at position ' + (index + 1)
                + ' in OMNIHUB_RELEASE_PUBLIC_KEYS (expected base64 for 32 bytes)');
        }
    });
}

function publicKeyBase64(privateKey) {
    const { x } = createPublicKey(privateKey).export({ format: 'jwk' });
    return Buffer.from(x, 'base64url').toString('base64');
}

function signingKey(pem) {
    const key = createPrivateKey(pem);
    if (key.asymmetricKeyType !== 'ed25519') throw new Error('Ed25519 private key required');
    return key;
}

function checkConfig(tag) {
    const version = releaseVersion(tag);
    const { packages } = JSON.parse(readFileSync(0, 'utf8'));
    const packageVersion = packages.find(pkg => pkg.name === 'main')?.version;
    if (version !== packageVersion) throw new Error('Release tag does not match main Cargo package version ' + packageVersion);
    const publicKeys = trustedKeys().map(({ encoded }) => encoded).join(',');
    console.log('version=' + version + '\npublic_keys=' + publicKeys);
}

async function verifyFileSet(directory, expected) {
    const entries = await readdir(directory, { withFileTypes: true });
    const names = new Set(entries.map(entry => entry.name));
    const missing = [...expected].filter(name => !names.has(name));
    if (missing.length) throw new Error('Missing release files: ' + missing.join(', '));
    for (const entry of entries) {
        if (!expected.has(entry.name) || !entry.isFile()) {
            throw new Error('Unexpected release file or type: ' + entry.name);
        }
    }
}

async function sha256(path) {
    const hash = createHash('sha256');
    for await (const chunk of createReadStream(path)) hash.update(chunk);
    return hash.digest('hex');
}

function manifest({ product, version, target, digest, expiry }) {
    return { schema: SCHEMA, product, version, target, sha256: digest, expires_at: expiry };
}

function envelopeText({ payload, signature }) {
    return JSON.stringify({ payload, signature }) + '\n';
}

async function writeSidecar(archive, key, metadata) {
    const payload = Buffer.from(JSON.stringify(manifest(metadata)));
    const envelope = {
        payload: payload.toString('base64'),
        signature: sign(null, payload, key).toString('base64'),
    };
    await writeFile(archive + SIDECAR_SUFFIX, envelopeText(envelope), { flag: 'wx' });
}

async function readMetadata(path) {
    const file = await lstat(path);
    if (!file.isFile() || file.size > MAX_METADATA_BYTES) {
        throw new Error('Invalid release metadata size or type: ' + path);
    }
    return readFile(path, 'utf8');
}

async function verifySidecar(archive, keys, metadata) {
    const text = await readMetadata(archive + SIDECAR_SUFFIX);
    const envelope = JSON.parse(text);
    if (text !== envelopeText(envelope)) throw new Error('Malformed signature envelope: ' + archive);
    const payload = base64(envelope.payload);
    const signature = base64(envelope.signature);
    if (signature.length !== SIGNATURE_BYTES || !keys.some(({ key }) => verify(null, payload, key, signature))) {
        throw new Error('Untrusted signature: ' + archive);
    }
    const expiry = JSON.parse(payload).expires_at;
    const expected = JSON.stringify(manifest({ ...metadata, expiry }));
    if (!Number.isSafeInteger(expiry) || expiry <= unixTime() || payload.toString('utf8') !== expected) {
        throw new Error('Signed release metadata mismatch or expiry: ' + archive);
    }
}

async function* releaseMetadata(directory, version) {
    for (const [name, target] of RELEASE_ARCHIVES) {
        const archive = join(directory, name);
        const file = await lstat(archive);
        if (!file.isFile() || !file.size || file.size > MAX_ARCHIVE_BYTES) {
            throw new Error('Invalid release archive size or type: ' + archive);
        }
        const digest = await sha256(archive);
        yield { archive, product: PRODUCT, version, target, digest, checksum: digest + '  ' + name + '\n' };
    }
}

async function signRelease(tag, directory, expiryArgument) {
    const version = releaseVersion(tag);
    const expiry = futureExpiry(expiryArgument);
    const keys = trustedKeys();
    const pem = process.env.OMNIHUB_RELEASE_SIGNING_KEY;
    if (!pem) throw new Error('OMNIHUB_RELEASE_SIGNING_KEY is required');
    const key = signingKey(pem);
    const publicKey = publicKeyBase64(key);
    if (!keys.some(({ encoded }) => encoded === publicKey)) {
        throw new Error('Signing key is outside the embedded release trust roots');
    }
    await verifyFileSet(directory, new Set(RELEASE_ARCHIVES.keys()));
    let checksums = '';
    for await (const metadata of releaseMetadata(directory, version)) {
        await writeSidecar(metadata.archive, key, { ...metadata, expiry });
        checksums += metadata.checksum;
    }
    await writeFile(join(directory, CHECKSUM_FILE), checksums, { flag: 'wx' });
}

async function verifyRelease(tag, directory) {
    const version = releaseVersion(tag);
    const keys = trustedKeys();
    const archives = [...RELEASE_ARCHIVES.keys()];
    const files = [...archives, ...archives.map(name => name + SIDECAR_SUFFIX), CHECKSUM_FILE];
    await verifyFileSet(directory, new Set(files));
    let checksums = '';
    for await (const metadata of releaseMetadata(directory, version)) {
        await verifySidecar(metadata.archive, keys, metadata);
        checksums += metadata.checksum;
    }
    if (await readMetadata(join(directory, CHECKSUM_FILE)) !== checksums) {
        throw new Error('Release checksums mismatch');
    }
    console.log(files.map(name => join(directory, name)).join('\n'));
}

async function signExternalArchive([archive, product, version, target, expiryArgument, keyPath]) {
    const expiry = futureExpiry(expiryArgument);
    const key = signingKey(await readFile(keyPath));
    const digest = await sha256(archive);
    await writeSidecar(archive, key, { product, version, target, digest, expiry });
    console.log('OMNIHUB_RELEASE_PUBLIC_KEYS=' + publicKeyBase64(key));
}

async function main(args) {
    const [command, tag, directory, expiry] = args;
    if (command === 'check-config' && args.length === 2) return checkConfig(tag);
    if (command === 'sign-release' && args.length === 4) return signRelease(tag, directory, expiry);
    if (command === 'verify-release' && args.length === 3) return verifyRelease(tag, directory);
    if (args.length === 6) return signExternalArchive(args);
    throw new Error('Usage: sign-release.mjs package product version target future_expiry_epoch external_key.pem');
}

try {
    await main(process.argv.slice(2));
} catch (error) {
    console.error(error.message);
    process.exitCode = 1;
}
