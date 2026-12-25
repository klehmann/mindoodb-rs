/** The reference's own scenario for invitations, with the Rust server (see invitations.sh). */
import fs from "fs";
import os from "os";
import path from "path";
import { spawn } from "child_process";
import { IsolatedInMemoryStoreFactory } from "./_helpers/multiDevice";
import { runJoinRequestInboxScenario } from "./_helpers/joinRequestInboxScenario";
import { BaseMindooTenantFactory } from "../core/BaseMindooTenantFactory";
import { NodeCryptoAdapter } from "../node/crypto/NodeCryptoAdapter";

test("invitations on the Rust server", async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "mdbrs-invitations-"));
  const port = Number(process.env.RUST_PORT ?? 1897);
  const factory = new BaseMindooTenantFactory(new IsolatedInMemoryStoreFactory(), new NodeCryptoAdapter());
  const server = await factory.createUserId("CN=join-inbox-server", "server-pass");
  const systemAdmin = await factory.createUserId("cn=sysadmin/o=join-inbox", "admin-pass");
  const write = (name: string, v: unknown) => fs.writeFileSync(path.join(dir, name), JSON.stringify(v));
  write("server.identity.json", server);
  write("trusted-servers.json", []);
  write("config.json", {
    joinRequests: { maxRequestsPerIpPerHour: 6 },
    capabilities: { "ALL:/system/*": [{ username: systemAdmin.username, publicsignkey: systemAdmin.userSigningKeyPair.publicKey }] },
  });
  const env = { ...process.env, MINDOODB_SERVER_PASSWORD: "server-pass" };
  const rust = spawn(process.env.MDB_SERVER_BIN!, [dir, String(port)], { env, stdio: "inherit" });
  const baseUrl = `http://127.0.0.1:${port}`;
  try {
    for (let i = 0; !(await fetch(`${baseUrl}/health`).then((r) => r.ok, () => false)); i++) {
      if (i > 100) throw new Error("the server does not start");
      await new Promise((resolve) => setTimeout(resolve, 100));
    }
    await runJoinRequestInboxScenario({ baseUrl, systemAdmin, systemAdminPassword: "admin-pass" });
  } finally {
    rust.kill();
    fs.rmSync(dir, { recursive: true, force: true });
  }
}, 120_000);
