import assert from "node:assert/strict";
import { scryptSync } from "node:crypto";
import test from "node:test";
import { hashPassword, verifyPassword } from "./crypto.js";

const options = {
  N: 32768,
  r: 8,
  p: 1,
  maxmem: 64 * 1024 * 1024,
};

test("hashPassword 异步返回且保留 salt:hex 编码", async () => {
  const pending = hashPassword("password-123");
  assert.ok(pending instanceof Promise);

  const stored = await pending;
  assert.match(stored, /^[0-9a-f]{32}:[0-9a-f]{128}$/);
  assert.equal(await verifyPassword("password-123", stored), true);
  assert.equal(await verifyPassword("wrong-password", stored), false);
});

test("verifyPassword 兼容既有 scrypt 参数生成的哈希", async () => {
  const salt = "00112233445566778899aabbccddeeff";
  const derived = scryptSync("password-123", salt, 64, options).toString("hex");
  const pending = verifyPassword("password-123", `${salt}:${derived}`);
  assert.ok(pending instanceof Promise);
  assert.equal(await pending, true);
  assert.equal(await verifyPassword("password-123", "invalid"), false);
});
