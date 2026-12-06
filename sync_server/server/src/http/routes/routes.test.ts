import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import Fastify from "fastify";
import { env } from "../../config/env.js";
import { DatabaseClient } from "../../db/database.js";
import { AuthService } from "../../services/auth.js";
import { verifyPassword } from "../../utils/crypto.js";
import { authPlugin } from "../plugins/auth.js";
import { registerAuthRoutes } from "./auth.js";
import { registerSyncRoutes } from "./sync.js";

test("auth/sync 路由集成及改密后的会话撤销", async (t) => {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "sync-server-routes-"));
  const database = new DatabaseClient(path.join(directory, "test.db"), env.migrationsPath);
  const app = Fastify({ logger: false });
  app.decorate("database", database);
  app.decorate("authService", new AuthService(database, 1));
  app.register(authPlugin);
  await registerAuthRoutes(app);
  await registerSyncRoutes(app);
  t.after(async () => {
    await app.close();
    fs.rmSync(directory, { recursive: true, force: true });
  });

  const registered = await app.inject({
    method: "POST",
    url: "/api/v1/auth/register",
    payload: { email: "user@example.com", password: "old-password-123" },
  });
  assert.equal(registered.statusCode, 200);
  const currentToken = registered.json().data.token as string;

  const config = await app.inject({
    method: "PUT",
    url: "/api/v1/sync/config",
    headers: { authorization: `Bearer ${currentToken}` },
    payload: { keyVerification: "verification", keyVersion: 1 },
  });
  assert.equal(config.statusCode, 200);
  assert.equal(config.json().data.keyVerification, "verification");

  const created = await app.inject({
    method: "POST",
    url: "/api/v1/sync/items",
    headers: { authorization: `Bearer ${currentToken}` },
    payload: { dataType: "connection", name: "example", encryptedData: "ciphertext", keyVersion: 1 },
  });
  assert.equal(created.statusCode, 201);
  const itemId = created.json().data.id as string;

  const item = await app.inject({
    method: "GET",
    url: `/api/v1/sync/items/${itemId}`,
    headers: { authorization: `Bearer ${currentToken}` },
  });
  assert.equal(item.statusCode, 200);
  assert.equal(item.json().data.encryptedData, "ciphertext");

  const stolenToken = (await app.inject({
    method: "POST",
    url: "/api/v1/auth/login",
    payload: { email: "user@example.com", password: "old-password-123" },
  })).json().data.token as string;
  const changed = await app.inject({
    method: "POST",
    url: "/api/v1/auth/change-password",
    headers: { authorization: `Bearer ${currentToken}` },
    payload: { currentPassword: "old-password-123", nextPassword: "new-password-123" },
  });
  assert.equal(changed.statusCode, 200);

  const currentSession = await app.inject({
    method: "GET",
    url: "/api/v1/auth/me",
    headers: { authorization: `Bearer ${currentToken}` },
  });
  const stolenSession = await app.inject({
    method: "GET",
    url: "/api/v1/auth/me",
    headers: { authorization: `Bearer ${stolenToken}` },
  });
  assert.equal(currentSession.statusCode, 200);
  assert.equal(stolenSession.statusCode, 401);
  const user = database.findUserByEmail("user@example.com");
  assert.ok(user);
  assert.equal(await verifyPassword("new-password-123", user.password_hash), true);
});
