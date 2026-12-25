/**
 * A TypeScript server and a Rust server that keep the same tenant (see peers.sh). With
 * DIRECT=1 they know only the Iroh address of each other, without relays.
 */
import fs from "fs";
import os from "os";
import path from "path";
import { spawn } from "child_process";
import type { AddressInfo } from "net";
import { NodeCryptoAdapter } from "../node/crypto/NodeCryptoAdapter";
import { BaseMindooTenantFactory } from "../core/BaseMindooTenantFactory";
import { InMemoryContentAddressedStoreFactory } from "../appendonlystores/InMemoryContentAddressedStoreFactory";
import { MindooDBServer } from "../node/server/MindooDBServer";
import { StoreKind } from "../core/types";
import { connectIrohStore } from "./_helpers/irohLiveServer";

const crypto = new NodeCryptoAdapter();
const T = "mixed";
const DIRECT = process.env.DIRECT === "1";

// Nothing leaves this machine: no relays and no name servers.
jest.mock("@number0/iroh", () => {
  const iroh = jest.requireActual("@number0/iroh");
  const bind = async (o: any) => {
    const b = iroh.Endpoint.builder();
    b.applyMinimal();
    b.relayMode(iroh.RelayMode.disabled());
    b.bindAddr("127.0.0.1:0");
    b.alpns(o.alpns);
    b.secretKey(o.secretKey);
    const e = await b.bind();
    e.online = async () => {};
    return e;
  };
  return { ...iroh, Endpoint: { bind } };
});

async function until(what: string, ok: () => Promise<boolean> | boolean) {
  for (let i = 0; !(await ok()); i++) {
    if (i > 200) throw new Error(`waited too long: ${what}`);
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
}

test("servers of both kinds", async () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "mdbrs-peers-"));
  const factory = new BaseMindooTenantFactory(new InMemoryContentAddressedStoreFactory(), crypto);
  const boss = await factory.createUserId("cn=sysadmin/o=peers", "boss");
  const config = (more: object) => ({
    capabilities: { "ALL:/system/*": [{ username: boss.username, publicsignkey: boss.userSigningKeyPair.publicKey }] },
    rateLimits: { system: { windowMs: 60_000, max: 10_000 } },
    ...(DIRECT ? { iroh: { enabled: true, secretKeyPath: "iroh-secret.key" } } : {}),
    ...more,
  });
  const prepare = async (name: string, c: object) => {
    const dir = path.join(root, name);
    fs.mkdirSync(dir);
    const id = await factory.createUserId(`CN=${name}`, "pw");
    const write = (file: string, v: unknown) => fs.writeFileSync(path.join(dir, file), JSON.stringify(v));
    write("server.identity.json", id);
    write("trusted-servers.json", []);
    write("config.json", c);
    const peer = (url: string) => ({
      name: id.username,
      signingPublicKey: id.userSigningKeyPair.publicKey as string,
      encryptionPublicKey: id.userEncryptionKeyPair.publicKey as string,
      url,
    });
    return { dir, write, peer };
  };

  const ts = await prepare("node", config({}));
  const node = new MindooDBServer(ts.dir, "pw", undefined, config({}) as any);
  const http = await new Promise<any>((resolve) => {
    const s = node.getApp().listen(0, "127.0.0.1", () => resolve(s));
  });
  const nodeUrl = `http://127.0.0.1:${(http.address() as AddressInfo).port}`;

  if (DIRECT) await node.startIrohIfEnabled();
  const nodeAddress = DIRECT ? `iroh:${node.getIrohStatus().ticket}` : nodeUrl;

  // The Rust server syncs by itself, the other one when asked.
  const port = Number(process.env.RUST_PORT ?? (DIRECT ? 1899 : 1896));
  const rustUrl = `http://127.0.0.1:${port}`;
  const rs = await prepare("rust", config({ cluster: { autoSync: true } }));
  rs.write("trusted-servers.json", [ts.peer(nodeAddress)]);
  const env = { ...process.env, MINDOODB_SERVER_PASSWORD: "pw", MINDOODB_IROH_RELAYS: "local", MINDOO_LOG_LEVEL: "info" };
  const rust = spawn(process.env.MDB_SERVER_BIN!, [rs.dir, String(port)], { env });
  let said = "";
  for (const out of [rust.stdout, rust.stderr]) out.on("data", (d) => (said += d));
  const ticket = () => /ticket (endpoint[a-z2-7]+)/.exec(said)?.[1];
  try {
    await until("start", () => fetch(`${rustUrl}/health`).then((r) => r.ok, () => false));
    if (DIRECT) await until("the address", () => !!ticket());
    node.getTenantManager().saveTrustedServer(rs.peer(DIRECT ? `iroh:${ticket()}` : rustUrl));
    node.getClusterManager().syncReplicators();
    const { tenant, adminUser } = await factory.createTenant({
      tenantId: T, adminName: `cn=admin/o=${T}`, adminPassword: "admin", userName: `cn=user/o=${T}`, userPassword: "user",
    });
    for (const url of [nodeUrl, rustUrl]) {
      await tenant.publishToServer(url, { systemAdminUser: boss, systemAdminPassword: "boss", adminUsername: adminUser.username });
    }
    const send = async (url: string, id: string, asAdmin = false) => {
      const auth = asAdmin ? { networkAuthOverride: { user: adminUser, password: "admin" } } : undefined;
      await (await tenant.openDB(id)).pushChangesTo(await tenant.connectToServer(url, id), auth);
      if (asAdmin) return;
      const files = StoreKind.attachments;
      await (await tenant.openDB(id)).pushChangesTo(await tenant.connectToServer(url, id, files), { storeKind: files });
    };
    const all = async (id: string, kind = StoreKind.docs) => {
      const there = async (url: string) => {
        const db = await tenant.connectToServer(url, id, kind as any);
        return (await db.getAllIds()).sort();
      };
      const [a, b] = [await there(nodeUrl), await there(rustUrl)];
      return { a, same: a.length > 0 && JSON.stringify(a) === JSON.stringify(b) };
    };
    const note = async (title: string, file = false) => {
      const db = await tenant.openDB("notes");
      const doc = await db.createDocument();
      await db.changeDoc(doc, async (d: any) => {
        d.getData().title = title;
        if (file) await d.addAttachment(new Uint8Array(300_000).fill(7), "a.bin", "application/octet-stream");
      });
    };

    await send(nodeUrl, "directory", true);
    const replicator = node.getClusterManager().getReplicator("CN=rust")!;
    expect(await replicator.refreshIntersection()).toEqual([T]);
    let run = await replicator.syncNow({ tenantId: T });
    expect(run.errors).toEqual([]);
    expect(run.pushed).toBeGreaterThan(0);
    expect((await all("directory")).same).toBe(true);

    if (DIRECT) {
      // A client without HTTP.
      const live: any = { info: { ticket: ticket(), tenantId: T, adminPassword: "admin" }, adminUser, crypto };
      const { store, io } = await connectIrohStore(live, "directory");
      const ids = await store.getAllIds();
      expect(ids.sort()).toEqual((await all("directory")).a);
      expect((await store.getEntries(ids)).map((e: any) => e.id).sort()).toEqual(ids);
      await io.close?.();
    }

    // To the Rust server, and fetched from there.
    await note("one", true);
    await send(rustUrl, "notes");
    run = await replicator.syncNow({ tenantId: T });
    expect([run.errors, run.held, run.rejected]).toEqual([[], 0, 0]);
    expect((await all("notes")).same).toBe(true);
    run = await replicator.syncNow({ tenantId: T });
    expect([run.pushed, run.pulled]).toEqual([0, 0]);

    // By itself, after the Rust server heard of it. It first has to find out that it shares
    // the tenant, which was made after it had asked.
    const admin = async (method: string, at: string, body?: object) => {
      const { MindooDBServerAdmin } = await import("../core/MindooDBServerAdmin");
      const a: any = new MindooDBServerAdmin({ serverUrl: rustUrl, systemAdminUser: boss, systemAdminPassword: "boss", cryptoAdapter: crypto });
      return a[method](at, body);
    };
    const { jobId } = await admin("runClusterAction", "refresh-intersection");
    await until("the job", async () => (await admin("getClusterJob", jobId)).state === "succeeded");
    const status = async () => (await admin("getClusterStatus", "")).peers[0];
    await until("the stream", async () => (await status()).eventsConnected);
    await note("two", true);
    await send(nodeUrl, "notes");
    await until("the note", async () => (await all("notes")).same && (await all("notes")).a.length >= 4);
    await until("the files", async () => (await all("notes", StoreKind.attachments)).same);
    expect((await all("notes", StoreKind.attachments)).a.length).toBeGreaterThanOrEqual(4);
    const s = await status();
    expect([s.state, s.health, s.lastError ?? null]).toEqual(["connected", "ok", null]);
    expect(s.transferredEntries).toBeGreaterThan(0);

    // Whoever got it first signed for it, on both.
    const receipts = async (url: string) => {
      const db = await tenant.connectToServer(url, "notes");
      const entries = await db.getEntries((await all("notes")).a);
      return entries.map((e: any) => [e.id, e.receivedAt, e.receivedByPublicKey]).sort();
    };
    const [a, b] = [await receipts(nodeUrl), await receipts(rustUrl)];
    expect(a).toEqual(b);
    expect(new Set(a.map((r: any) => r[2])).size).toBe(2);
  } finally {
    rust.kill();
    await node.stopCluster();
    if (DIRECT) await node.stopIroh();
    http.closeAllConnections();
    http.close();
    fs.rmSync(root, { recursive: true, force: true });
  }
}, 120_000);
