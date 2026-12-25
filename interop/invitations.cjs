// What TypeScript makes for an invitation (throwaway keys), for `ts_invitations`:
//   node interop/invitations.cjs     writes crates/core/tests/invitations.json
// The server side: invitations.sh
const path = require("path"), fs = require("fs");
const MDB = process.env.MINDOODB_DIR ?? path.resolve(__dirname, "../../mindoodb");
const C = require(`${MDB}/dist/core/joinrequests/crypto.js`);
const { NodeCryptoAdapter } = require(`${MDB}/dist/node/crypto/NodeCryptoAdapter.js`);
const { BaseMindooTenantFactory } = require(`${MDB}/dist/core/BaseMindooTenantFactory.js`);
const { InMemoryContentAddressedStoreFactory } = require(`${MDB}/dist/appendonlystores/InMemoryContentAddressedStoreFactory.js`);
console.log = () => {};
(async () => {
  const crypto = new NodeCryptoAdapter(), subtle = crypto.getSubtle();
  const admin = await new BaseMindooTenantFactory(new InMemoryContentAddressedStoreFactory(), crypto).createUserId("CN=admin/O=acme", "userpassword123");
  const encryptionPublicKey = admin.userEncryptionKeyPair.publicKey, signingPublicKey = admin.userSigningKeyPair.publicKey;
  const invitationId = C.newInvitationId(crypto), nonce = C.newInvitationNonce(crypto);
  const fragment = C.buildInvitationLinkFragment({ serverUrl: "https://sync.example.com:8443/a b/", tenantId: "acme", invitationId, nonce,
    keyFingerprint: await C.invitationKeyFingerprint(subtle, encryptionPublicKey), tenantLabel: "Schüler & Co. *~'(1+1)" });
  const request = { v: 1, username: "cn=Jörg \"J\" Ä/o=acme", signingPublicKey, encryptionPublicKey, userPublicKey: encryptionPublicKey };
  const hash = await C.joinRequestHash(subtle, "acme", invitationId, request);
  const v = {
    admin, fragment, nonceHash: await C.hashInvitationNonce(subtle, nonce),
    prefill: await C.sealInviteePrefill(crypto, nonce, { firstName: "Gerda", email: "gerda@example.com" }),
    username: request.username, proof: await C.computeJoinRequestHmac(subtle, nonce, hash), code: C.verificationCodeFromHash(hash),
    seal: (await C.sealForAdmins(crypto, new TextEncoder().encode("secret list"), [{ encryptionPublicKey }])).blob,
  };
  fs.writeFileSync(path.resolve(__dirname, "../crates/core/tests/invitations.json"), JSON.stringify(v, null, 1) + "\n");
})();
