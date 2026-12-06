// 6.3 共享 fixtures 驱动的 Web 侧测试：同步 bundle AEAD 信封（V2）+ 主密钥 verifier（V1/V3）
//
// fixtures 由 Rust 实现（crates/core/src/cloud_sync/bundle_aead.rs）一次性生成，
// 本测试验证 Web 端实现与 Rust 实现的协议互操作性，以及负向用例
// （错钥、错 owner、错存储键、不支持版本）。
//
// bundle 解密路径（Rust bundle_aead.rs）：
//   密钥 = argon2id(master_key, MASTER_KEY_APP_SALT_V3)（应用级常量盐，
//   与 Rust derive_key_v3 共享参数），AAD = "omnihub.sync-bundle.v2‖owner‖bundle_key"。
import { describe, expect, it } from "vitest";
import { argon2id } from "hash-wasm";
import {
  MASTER_KEY_APP_SALT_V3,
  SyncCryptoError,
  verifySyncMasterKey,
} from "@/utils/syncCrypto";
import fixtures from "../../../fixtures/sync_bundle_aead.json";

const ARGON2_MEMORY_SIZE_KIB = 19456;
const ARGON2_ITERATIONS = 2;
const ARGON2_PARALLELISM = 1;

const bundle = fixtures.bundle_aead as {
  master_key: string;
  owner_id: string;
  bundle_key: string;
  aad_prefix: string;
  envelope_prefix: string;
  plaintext: Record<string, unknown>;
  valid_v2_envelope: string;
  negative: Record<string, string>;
};

const verification = fixtures.key_verification as {
  master_key: string;
  verifier_v3: string;
  verifier_v1: string;
  negative: Record<string, string>;
};

function decodeBase64(value: string): Uint8Array {
  try {
    const binary = atob(value);
    const bytes = new Uint8Array(binary.length);
    for (let index = 0; index < binary.length; index += 1) {
      bytes[index] = binary.charCodeAt(index);
    }
    return bytes;
  } catch {
    throw new SyncCryptoError("密文编码无效，无法完成解密");
  }
}

function bundleAad(ownerId: string, bundleKey: string): Uint8Array {
  return new TextEncoder().encode(
    `${bundle.aad_prefix}\u{2016}${ownerId}\u{2016}${bundleKey}`,
  );
}

/// 复刻 Rust 端 bundle AEAD 解密（V2 信封），验证与 Web 派生路径的互操作性
async function decryptBundleEnvelope(
  envelope: string,
  masterKey: string,
  ownerId: string,
  bundleKey: string,
): Promise<string> {
  if (!envelope.startsWith(bundle.envelope_prefix)) {
    throw new SyncCryptoError("unsupported bundle envelope");
  }
  const combined = decodeBase64(envelope.slice(bundle.envelope_prefix.length));
  const nonce = combined.slice(0, 12);
  const ciphertext = combined.slice(12);
  const asBuffer = (bytes: Uint8Array): ArrayBuffer =>
    bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength) as ArrayBuffer;

  const keyBytes = (await argon2id({
    password: masterKey,
    salt: new TextEncoder().encode(MASTER_KEY_APP_SALT_V3),
    parallelism: ARGON2_PARALLELISM,
    memorySize: ARGON2_MEMORY_SIZE_KIB,
    iterations: ARGON2_ITERATIONS,
    hashLength: 32,
    outputType: "binary",
  })) as Uint8Array;

  const key = await crypto.subtle.importKey(
    "raw",
    asBuffer(keyBytes),
    "AES-GCM",
    false,
    ["decrypt"],
  );

  const plaintext = await crypto.subtle.decrypt(
    {
      name: "AES-GCM",
      iv: asBuffer(nonce),
      additionalData: asBuffer(bundleAad(ownerId, bundleKey)),
    },
    key,
    asBuffer(ciphertext),
  );
  return new TextDecoder().decode(plaintext);
}

describe("bundle AEAD envelope fixtures (6.3)", () => {
  it("envelope has V2 prefix and decodable payload", () => {
    expect(bundle.valid_v2_envelope.startsWith(bundle.envelope_prefix)).toBe(true);
    const payload = bundle.valid_v2_envelope.slice(bundle.envelope_prefix.length);
    expect(() => atob(payload)).not.toThrow();
  });

  it("envelope never leaks plaintext", () => {
    expect(bundle.valid_v2_envelope).not.toContain("type_timestamps");
    expect(bundle.valid_v2_envelope).not.toContain("connections");
  });

  it("web decrypts rust-encrypted envelope with correct key/owner/bundle_key", async () => {
    const plaintext = await decryptBundleEnvelope(
      bundle.valid_v2_envelope,
      bundle.master_key,
      bundle.owner_id,
      bundle.bundle_key,
    );
    expect(JSON.parse(plaintext)).toEqual(bundle.plaintext);
  });

  it("wrong master key fails", async () => {
    await expect(
      decryptBundleEnvelope(
        bundle.valid_v2_envelope,
        bundle.negative.wrong_master_key as string,
        bundle.owner_id,
        bundle.bundle_key,
      ),
    ).rejects.toBeInstanceOf(Error);
  });

  it("wrong owner (AAD mismatch) fails", async () => {
    await expect(
      decryptBundleEnvelope(
        bundle.valid_v2_envelope,
        bundle.master_key,
        bundle.negative.wrong_owner_id as string,
        bundle.bundle_key,
      ),
    ).rejects.toBeInstanceOf(Error);
  });

  it("wrong bundle_key (AAD mismatch) fails", async () => {
    await expect(
      decryptBundleEnvelope(
        bundle.valid_v2_envelope,
        bundle.master_key,
        bundle.owner_id,
        bundle.negative.wrong_bundle_key as string,
      ),
    ).rejects.toBeInstanceOf(Error);
  });

  it("unsupported envelope version is rejected structurally", async () => {
    await expect(
      decryptBundleEnvelope(
        bundle.negative.unsupported_envelope as string,
        bundle.master_key,
        bundle.owner_id,
        bundle.bundle_key,
      ),
    ).rejects.toBeInstanceOf(SyncCryptoError);
    await expect(
      decryptBundleEnvelope(
        bundle.negative.malformed_envelope as string,
        bundle.master_key,
        bundle.owner_id,
        bundle.bundle_key,
      ),
    ).rejects.toBeInstanceOf(SyncCryptoError);
  });
});

describe("key verification fixtures (6.3 / 6.2)", () => {
  it("V3 verifier validates correct master key", async () => {
    const ok = await verifySyncMasterKey(verification.master_key, verification.verifier_v3);
    expect(ok).toBe(true);
  });

  it("V3 verifier rejects wrong master key", async () => {
    const ok = await verifySyncMasterKey(
      verification.negative.wrong_master_key as string,
      verification.verifier_v3,
    );
    expect(ok).toBe(false);
  });

  it("V1 verifier validates correct master key (legacy read path)", async () => {
    const ok = await verifySyncMasterKey(verification.master_key, verification.verifier_v1);
    expect(ok).toBe(true);
  });

  it("V1 verifier rejects wrong master key", async () => {
    const ok = await verifySyncMasterKey(
      verification.negative.wrong_master_key as string,
      verification.verifier_v1,
    );
    expect(ok).toBe(false);
  });

  it("unsupported verifier version throws structured error", async () => {
    await expect(
      verifySyncMasterKey(verification.master_key, verification.negative.unsupported_version as string),
    ).rejects.toBeInstanceOf(SyncCryptoError);
    await expect(
      verifySyncMasterKey(verification.master_key, verification.negative.unsupported_version as string),
    ).rejects.toThrow(/不支持的密钥版本/);
  });

  it("empty inputs return false", async () => {
    expect(await verifySyncMasterKey("", verification.verifier_v3)).toBe(false);
    expect(await verifySyncMasterKey(verification.master_key, "")).toBe(false);
  });
});
