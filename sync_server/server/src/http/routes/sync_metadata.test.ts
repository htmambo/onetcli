import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import Fastify from "fastify";
import { env } from "../../config/env.js";
import { DatabaseClient } from "../../db/database.js";
import { AuthService } from "../../services/auth.js";
import { authPlugin } from "../plugins/auth.js";
import { registerSyncRoutes } from "./sync.js";

test("sync metadata and summaries are scoped to the owner and track revision changes", async (t) => {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "sync-metadata-"));
  const db = new DatabaseClient(path.join(directory, "test.db"), env.migrationsPath);
  const auth = new AuthService(db, 1);
  const app = Fastify({ logger: false });
  t.after(async () => {
    await app.close();
    db.close();
    fs.rmSync(directory, { recursive: true, force: true });
  });
  app.decorate("database", db);
  app.decorate("authService", auth);
  app.register(authPlugin);
  await registerSyncRoutes(app);

  const owner = await auth.register("metadata-owner@example.invalid", "fixture-password");
  const other = await auth.register("metadata-other@example.invalid", "fixture-password");
  const create = (ownerId: string, dataType: string) => db.createSyncItem({
    ownerId, dataType, name: dataType, encryptedData: "ciphertext-fixture", keyVersion: 1, checksum: "",
  });
  const legacy = create(owner.user.id, "certificate");
  const current = create(owner.user.id, "credential");
  const deleted = create(owner.user.id, "credential");
  const otherItem = create(other.user.id, "connection");
  assert.ok(db.softDeleteSyncItem(owner.user.id, deleted.id, deleted.version));
  const get = (suffix: string) => app.inject({
    url: "/api/v1/sync/" + suffix, headers: { authorization: "Bearer " + owner.token },
  });
  assert.equal((await app.inject({ url: "/api/v1/sync/metadata" })).statusCode, 401);
  const summary = await get("summary");
  assert.equal(summary.statusCode, 200);
  assert.deepEqual(summary.json().data, [
    { dataType: "certificate", active: 1, deleted: 0 },
    { dataType: "credential", active: 1, deleted: 1 },
  ]);
  const first = await get("metadata?status=active&dataType=credential&limit=1");
  assert.equal(first.statusCode, 200);
  const { data, nextCursor } = first.json();
  assert.equal(data.length, 1);
  assert.ok(nextCursor);
  assert.doesNotMatch(first.body, /encryptedData|ciphertext-fixture/);
  const projected = db.listSyncMetadata({ ownerId: owner.user.id, status: "active", limit: 1 }).items[0];
  assert.ok(projected);
  assert.equal("encrypted_data" in projected, false);
  const nextUrl = "metadata?status=active&dataType=credential&limit=1&cursor=" + encodeURIComponent(nextCursor);
  create(other.user.id, "workspace");
  const second = await get(nextUrl);
  assert.equal(second.statusCode, 200);
  assert.deepEqual(new Set([data[0].id, second.json().data[0].id]), new Set([legacy.id, current.id]));
  assert.equal(second.json().nextCursor, null);
  assert.equal((await get("metadata?status=deleted")).json().data[0].id, deleted.id);
  assert.equal((await get("metadata?status=all")).json().data.length, 3);
  assert.equal((await get("items/" + otherItem.id)).statusCode, 404);
  assert.equal((await get("items/" + legacy.id)).json().data.encryptedData, "ciphertext-fixture");
  assert.equal((await get("items?dataType=credential")).json().data.length, 2);
  for (const query of ["status=unknown", "limit=0", "cursor=invalid"]) {
    assert.equal((await get("metadata?" + query)).statusCode, 400);
  }

  const restore = (id: string, version: number) => app.inject({
    method: "PATCH", url: "/api/v1/sync/items/" + id + "/restore", payload: { version },
    headers: { authorization: "Bearer " + owner.token },
  });
  assert.equal((await restore(otherItem.id, otherItem.version)).statusCode, 409);
  assert.equal((await restore(deleted.id, deleted.version)).statusCode, 409);
  const restored = await restore(deleted.id, deleted.version + 1);
  assert.equal(restored.statusCode, 200);
  assert.equal(restored.json().data.deletedAt, null);
  assert.equal(restored.json().data.version, deleted.version + 2);
  assert.doesNotMatch(restored.body, /encryptedData|ciphertext-fixture/);
  assert.equal((await get("items/" + deleted.id)).json().data.encryptedData, "ciphertext-fixture");
  assert.equal((await get(nextUrl)).statusCode, 409);
});
