import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { promisify } from "node:util";
import test from "node:test";
import { env } from "../config/env.js";
import { DatabaseClient } from "./database.js";

const run = promisify(execFile);

test("多个写进程不能越过同一用户的同步配额", async () => {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "sync-quota-race-"));
  const databasePath = path.join(directory, "test.db");
  const db = new DatabaseClient(databasePath, env.migrationsPath);
  try {
    const user = db.createUser("quota-race@example.invalid", "hash");
    const script = `
      const { DatabaseClient } = await import(process.env.TEST_DATABASE_MODULE);
      const db = new DatabaseClient(process.env.TEST_DATABASE_PATH, process.env.TEST_MIGRATIONS);
      let accepted = 0;
      try {
        for (let i = 0; i < 10; i++) {
          try {
            db.createSyncItem({ownerId: process.env.TEST_OWNER, dataType: 'test',
              name: '', encryptedData: 'payload', keyVersion: 3, checksum: ''});
            accepted++;
          } catch (error) { if (error.statusCode !== 413) throw error; }
        }
        console.log(accepted);
      } finally { db.close(); }
    `;
    const results = await Promise.all(Array.from({ length: 4 }, () => run(
      process.execPath, ["--import", "tsx", "--input-type=module", "--eval", script],
      { env: { ...process.env, TEST_DATABASE_MODULE: new URL("./database.ts", import.meta.url).href,
        TEST_DATABASE_PATH: databasePath, TEST_MIGRATIONS: env.migrationsPath, TEST_OWNER: user.id,
        SYNC_SERVER_MAX_USER_ITEMS: "10", SYNC_SERVER_MAX_ITEM_BYTES: "100",
        SYNC_SERVER_MAX_USER_BYTES: "70" } },
    )));
    assert.equal(results.reduce((sum, result) => sum + Number(result.stdout.trim()), 0), 10);
    assert.equal(db.listSyncPage({ ownerId: user.id, limit: 100 }).items.length, 10);
  } finally {
    db.close();
    fs.rmSync(directory, { recursive: true, force: true });
  }
});
