# The MindooDB server

`mdb-server` is the sync server of MindooDB. It stores the encrypted entries of tenants, passes them on between devices, and checks who may read and write.
It cannot read what it stores: the keys stay with the people and their devices.

This page tells how to install one, how to open it for everybody as a demo server, and how to update it.

> **Early version.** The server is for trying out and not for production yet.

- [Just testing an app? Use the demo server](#just-testing-an-app-use-the-demo-server)
- [On your own computer](#on-your-own-computer)
- [On the internet](#on-the-internet)
- [Who may do what: `config.json`](#who-may-do-what-configjson)
- [Demo mode: everybody may create tenants](#demo-mode-everybody-may-create-tenants)
- [Put a tenant on the server](#put-a-tenant-on-the-server)
- [Updates](#updates)
- [Backup and restore](#backup-and-restore)
- [Settings](#settings)
- [Reachable without a public address](#reachable-without-a-public-address)
- [Several servers](#several-servers)
- [Files in the data directory](#files-in-the-data-directory)
- [If something does not work](#if-something-does-not-work)

## Just testing an app? Use the demo server

`https://demo-server1.mindoodb.com` is a server for developers. Everybody may put a tenant on it, without an account or an identity file:

```rust
team.publish("https://demo-server1.mindoodb.com", None)?;
```

The content is end-to-end encrypted there too. But it is a test server: use it for test data only, and do not count on it keeping them.

## On your own computer

For developing, or for a network of your own. The server speaks plain HTTP on port 1661 here. There are two ways.

### With Docker

In a checkout of this repository:

```sh
git clone https://github.com/klehmann/mindoodb-rs.git && cd mindoodb-rs
docker build -t mindoodb-rs-server .

# The directory for the data, and a random password that protects the server's identity
mkdir -p ../mindoodb-rs-data/server
(umask 077; head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n' > ../mindoodb-rs-data/.server_unlock)
DATA=$(cd ../mindoodb-rs-data && pwd)

# Once: the server's identity, and a system administrator if you want one
docker run --rm -it --user "$(id -u):$(id -g)" -v "$DATA/server:/data" \
  -v "$DATA/.server_unlock:/run/secrets/server_unlock:ro" -e MINDOODB_SERVER_PASSWORD_FILE=/run/secrets/server_unlock \
  --entrypoint mdb mindoodb-rs-server init --name server1/acme --data-dir /data

# Start it
docker run -d --name mindoodb --restart unless-stopped --user "$(id -u):$(id -g)" -p 127.0.0.1:1661:1661 -v "$DATA/server:/data" \
  -v "$DATA/.server_unlock:/run/secrets/server_unlock:ro" -e MINDOODB_SERVER_PASSWORD_FILE=/run/secrets/server_unlock \
  mindoodb-rs-server

curl http://localhost:1661/health
```

`127.0.0.1:` in front of the port keeps the server to this computer. For phones in your network leave it out.

### Without Docker

You need Rust and a C compiler, see [`DEVELOPMENT.md`](DEVELOPMENT.md). `mdb` is the command line tool of this repository.

```sh
cargo build --release -p mdb-server -p mdb
mkdir -p ../mindoodb-rs-data
(umask 077; head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n' > ../mindoodb-rs-data/.server_unlock)
export MINDOODB_SERVER_PASSWORD_FILE=../mindoodb-rs-data/.server_unlock

target/release/mdb init --name server1/acme --data-dir ../mindoodb-rs-data/server     # once
target/release/mdb-server ../mindoodb-rs-data/server 1661                             # add 0.0.0.0 for the whole network
```

### What `mdb init` asks

- `--name` is the name of the server and your organization, such as `server1/acme`. It gets keys of its own.
- **"Create a system admin now?"** Answer `y`. The system administrator may put tenants on the server and change its settings, and at first nobody else
  may. You choose a name, such as `sysadmin/acme`, and a password. At the end it prints where the administrator's identity file is.
- For a pure demo server you need no administrator: answer `n`, and go on with [demo mode](#demo-mode-everybody-may-create-tenants).

**The identity file is what you need next.** For `sysadmin/acme` it is called `system-admin-cn=sysadmin-o=acme.identity.json` and lies in the data
directory, beside `config.json`. On the computer where you installed the server that is
`../mindoodb-rs-data/server/`, seen from the checkout. (With Docker it prints `/data/`, which is the same directory seen from inside.) The server itself does not need this file: it knows the administrator by the public key in `config.json`.
Move the file to the computer where you create tenants, and go on with [Put a tenant on the server](#put-a-tenant-on-the-server).

You said `n` and want one after all, or somebody else should create tenants? See [further administrators](#further-administrators).

## On the internet

You need a server with Debian 12 or 13, or Ubuntu 22.04 or 24.04, a host name such as `sync.example.com`, and port 443 reachable from outside. Two scripts do the rest.

**1. Get the scripts**, as root on the server:

```sh
apt-get update && apt-get install -y git
git clone https://github.com/klehmann/mindoodb-rs.git /opt/mindoodb-rs && cd /opt/mindoodb-rs
```

**2. Harden the server (for a fresh one, recommended):**

```sh
./serversetup.sh
```

It installs Docker, automatic security updates and a firewall, and moves SSH behind a WireGuard tunnel (`10.12.0.0/24`). It prints the configuration for the
WireGuard app on your computer. It waits until you have logged in over the tunnel, then ends the public SSH access; until you run
`./serversetup.sh confirm`, a timer brings it back. The script was made for Hetzner Cloud. If you use another provider or your own hardening,
skip it and install [Docker with the compose plugin](https://docs.docker.com/engine/install/) yourself.

**3. Install the server:**

```sh
./install.sh --dry-run     # shows what it would do
./install.sh
```

It asks for the host name, the name of the server's identity (`server1/acme`), and an e-mail address for Let's Encrypt. Then it

1. builds the image,
2. creates the server's identity and offers to create a system administrator, see [above](#what-mdb-init-asks),
3. shows the DNS records to enter at your DNS provider, and waits until they are right,
4. starts the server and, in front of it, [Caddy](https://caddyserver.com), which gets the certificate for HTTPS and renews it.

**4. Check it:**

```sh
./install.sh status
curl https://sync.example.com/health
```

**5. Move the administrator's file to your own computer.** You need it there to [put a tenant on the server](#put-a-tenant-on-the-server). On the server,
move it to where the user with whom you log in may read it:

```sh
sudo sh -c "mv /opt/mindoodb-rs-data/server/system-admin-*.identity.json $HOME/ && chown $USER $HOME/system-admin-*.identity.json"
```

Then on your computer, with the user and address with which you log in. After `serversetup.sh` these are:

```sh
scp 'mindoodbadmin@10.12.0.1:system-admin-*.identity.json' .
ssh mindoodbadmin@10.12.0.1 'rm system-admin-*.identity.json'      # when the copy is there
```

`install.sh` keeps your answers in `.env`. Run it again to change something; what is there stays. It also runs without questions, behind
a proxy of your own (`PROXY=none`), or next to another service on port 443: `./install.sh --help` lists the settings.

**Coming from the MindooDB server for Node.js?** Stop it, then `DATA_DIR=<its directory> ./install.sh` goes on with its data. Its password file `.server_unlock`
is expected beside `server/`. Never run both on the same directory.

## Who may do what: `config.json`

The file `config.json` in the data directory lists who may administer the server. `mdb init` writes one with full rights for the administrator it created:

```json
{
  "capabilities": {
    "ALL:/system/*": [
      { "username": "cn=sysadmin/o=acme", "publicsignkey": "-----BEGIN PUBLIC KEY-----\n…\n-----END PUBLIC KEY-----" }
    ]
  }
}
```

A rule is a method (`GET`, `POST`, `PUT`, `DELETE`, `PATCH` or `ALL`) and a path, in which one `*` stands for any text. Behind it are the people it is for, each with name **and**
public key. Everything that no rule allows is forbidden.

| Rule | Allows |
|---|---|
| `ALL:/system/*` | everything |
| `POST:/system/tenants/*` | creating tenants |
| `POST:/system/tenants/acme-*` | creating tenants whose id begins with `acme-` |
| `GET:/system/tenants` | listing the tenants |
| `DELETE:/system/tenants/*` | deleting any tenant |

The administrator of a tenant may always delete that one tenant from the server, without a rule.

### Further administrators

For another administrator, or for somebody who may only create tenants:

1. That person makes an identity file on their own computer, and gives you its public half, which is no secret:

   ```sh
   cargo build --release -p mdb
   target/release/mdb identity create --name anna/acme anna.identity.json
   target/release/mdb identity export-public anna.identity.json
   ```
2. Add them to a rule in `config.json`. `username` is as in the output, and `publicsignkey` is what is called `userSigningPublicKey` there, with its `\n`:

   ```json
   "POST:/system/tenants/*": [
     { "username": "cn=anna/o=acme", "publicsignkey": "-----BEGIN PUBLIC KEY-----\n…\n-----END PUBLIC KEY-----" }
   ]
   ```
3. Restart the server.

They then create tenants with their own file and password, as [below](#put-a-tenant-on-the-server).

**After you have edited the file, restart the server:** `docker compose restart mindoodb` after `install.sh`, `docker restart mindoodb` for the container
[above](#with-docker). If the file has a mistake, the server does not start, and the log says why. A change over the API (`PUT /system/config`) needs no restart, except for
rate limits. It keeps the old version as `config.<time>.json`, and refuses changes with which you would lock yourself out.

These rules are about administration only. Who may read and write in a tenant is decided by the administrators of the tenant.

## Demo mode: everybody may create tenants

Normally only people in `config.json` may put a tenant on the server. For a demo or test server, let everybody do it with `*` as name and key:

```json
{
  "capabilities": {
    "POST:/system/tenants/*": [
      { "username": "*", "publicsignkey": "*" }
    ]
  }
}
```

If you have a system administrator, keep the rule `ALL:/system/*` beside it. Restart the server afterwards. Then `publish` needs no identity file:

```rust
team.publish("http://localhost:1661", None)?;
```

What you should know before you open a server like this:

- **`*` is accepted only for creating tenants.** Nobody can list, read, change or delete the tenants of others with it. An existing tenant cannot be taken over either.
- **To allow only some names,** put the beginning into the rule: `POST:/system/tenants/demo-*`. The tenant ids of the SDKs are random, so this is for tools that choose the id.
- **Nothing is cleaned up.** Tenants stay until somebody deletes them, and there is no limit on how much they store. Watch the disk.
- An address may send 30 administrative requests in a minute, see [rate limits](#rate-limits).

**To end demo mode,** remove the rule and restart. Tenants that are there go on working.

## Put a tenant on the server

A tenant is founded on a device, not on the server. **`publish` puts it on the server**, and for that the server asks who may do it. In [demo mode](#demo-mode-everybody-may-create-tenants)
that is everybody. Otherwise `publish` needs the identity file of the [system administrator](#what-mdb-init-asks), or of somebody else whom `config.json` allows it, and the password
that was chosen for it.

Two administrators have a part in this. Do not mix them up:

| | System administrator | Administrator of the tenant |
|---|---|---|
| Comes from | `mdb init` on the server | founding the tenant in an app |
| Is called | as you chose, such as `cn=sysadmin/o=acme` | `cn=admin/o=Acme`, after the organization of the founder |
| Keys are in | `system-admin-….identity.json` | `account.json` in the directory of the app, encrypted |
| Password | the one chosen in `mdb init` | the one that the founder gave to `Tenant.create`. There is no other |
| Is for | putting tenants on the server, settings of the server | inviting people, rights, everything in the tenant |
| Can read the content | no | yes |

`Tenant.create` makes the administrator of the tenant by itself, beside the identity of the founder. At first these keys are only on that one device: if it is lost, nobody can let
people in any more. So share them with a second device soon, see [the guide](docs/guide.md#an-administrator-with-more-than-one-device).

The system administrator is needed once for each tenant. Afterwards nobody needs the file: inviting, joining and syncing work with the rights in the tenant.

### Try it without writing code

With the example of the Rust SDK, in a checkout of this repository on the computer where the identity file is. It asks for the passwords:

```sh
cargo run --example notes -- /tmp/anna create "Our notes" "Anna Smith/Acme"    # founds the tenant. The password is a new one, for Anna
cargo run --example notes -- /tmp/anna add "Buy milk"
cargo run --example notes -- /tmp/anna publish http://localhost:1661 "../mindoodb-rs-data/server/system-admin-cn=sysadmin-o=acme.identity.json"
```

The last one asks for Anna's password first, and then for that of the system administrator. In demo mode leave the file out. Now the tenant is on the server, and a second person can come in:

```sh
cargo run --example notes -- /tmp/anna invite                                   # prints a link
cargo run --example notes -- /tmp/ben join "<link>" "Ben Miller/Acme" "Phone"   # in a second terminal. Shows a code and waits
cargo run --example notes -- /tmp/anna requests                                 # compare the code, and answer y
cargo run --example notes -- /tmp/ben list                                      # shows "Buy milk"
```

### In your own program

`publish` takes the **content** of the identity file as text, not its path. In Rust:

```rust
use mindoodb::Tenant;

let team = Tenant::create("data/anna", "Our notes", "Anna Smith/Acme", "Anna's password")?;   // also for the tenant's administrator
let server_admin = std::fs::read_to_string("system-admin-cn=sysadmin-o=acme.identity.json")?;
team.publish("https://sync.example.com", Some((&server_admin, "password of the system administrator")))?;
```

With [Node.js](https://github.com/klehmann/mindoodb-sdk-node):

```js
import { readFileSync } from 'node:fs';
import { Tenant } from 'mindoodb-node';

const team = await Tenant.create('data/anna', { label: 'Our notes', name: 'Anna Smith/Acme', password: "Anna's password" });   // also for the tenant's administrator
const file = readFileSync('system-admin-cn=sysadmin-o=acme.identity.json', 'utf8');
await team.publish('https://sync.example.com', { file, password: 'password of the system administrator' });
```

It is the same in the other SDKs: `publish(url, file, password)` in Kotlin and Java, `publish(to:user:password:)` in Swift, `publish(url, user:, password:)` in Dart. Their guides go on from there.

### Who does this in a real app?

Never put the identity file into an app that you give to others: whoever has it and the password can administer your server. There are three ways:

- **You create the tenants**, with a program of your own as above, and send the people a link from `invite`. They need no file.
- **Somebody else creates them** with an identity of their own that may do nothing else, see [further administrators](#further-administrators).
- **Everybody may create tenants**: [demo mode](#demo-mode-everybody-may-create-tenants). Then your app calls `publish` without an identity.

## Updates

### Installed with `install.sh`

```sh
cd /opt/mindoodb-rs
BACKUP=yes ./install.sh update
```

This fetches the new version with `git pull`, builds the image while the old server goes on running, makes a [backup](#backup-and-restore), and restarts. The server
is away for the backup and for a few seconds. **If the new version does not get healthy, the script goes back to the old image by itself** and shows the log. Without
`BACKUP=yes` it makes no backup.

Your data, `config.json`, `.env` and `server.env` stay as they are. Devices notice nothing but the short break: they keep working offline and sync again afterwards.

The operating system is not part of this. `serversetup.sh` has turned on automatic security updates for it.

### Your own container

```sh
git pull && docker build -t mindoodb-rs-server .
docker rm -f mindoodb
```

Then start it again with the same `docker run -d …` as [above](#with-docker). Do not run `mdb init` again: the identity of the server must stay the same.

### Without Docker

```sh
git pull && cargo build --release -p mdb-server -p mdb
```

Then restart `mdb-server`.

## Backup and restore

```sh
./install.sh backup
```

stops the server, writes everything into `<data>/backups/mindoodb-<time>.tgz`, and starts it again. **Copy the file to another machine.** It contains the server's
identity together with its password, so keep it safe.

To restore on a new machine, clone this repository, unpack the file, and install:

```sh
mkdir -p ../mindoodb-rs-data
tar -xzf mindoodb-<time>.tgz -C ../mindoodb-rs-data
mv ../mindoodb-rs-data/.env ../mindoodb-rs-data/server.env .
./install.sh
```

If the data directory or the address of the machine is another one than before, change `DATA_DIR`, `SERVER_IPV4` and `SERVER_IPV6` in `.env` first.

Without `install.sh`: stop the server and copy the data directory and the password file. Do not copy the files of a running server.

## Settings

Environment variables. After `install.sh` they belong into `server.env`; after a change: `docker compose up -d`.

| Variable | For |
|---|---|
| `MINDOODB_SERVER_PASSWORD_FILE` | the file with the password of the server's identity. `install.sh` sets it |
| `MINDOODB_CORS_ORIGIN` | web pages that may use the server, separated by commas. Not set: those of [Haven](https://haven.mindoodb.com). **A web app of your own needs this**; a list replaces the default. `none`: no page |
| `MINDOODB_ADMIN_ALLOWED_IPS` | addresses or networks from which the server may be administered, such as `203.0.113.7,10.0.0.0/8`. In demo mode tenants can be created only from there too |
| `MINDOODB_TRUST_PROXY` | how many proxies are in front, so that limits count for each client. `install.sh` sets `1` for Caddy |
| `MINDOODB_JSON_BODY_LIMIT` | the largest request, `5mb` if not set |
| `MINDOODB_TRANSFER_MEMORY` | how much memory large uploads and downloads use together, `32mb` if not set. Whoever does not fit in waits for up to five seconds. Very slow connections can go beyond it |
| `MINDOODB_TENANT_IDLE_MINUTES` | after how many minutes an unused tenant, or an unused database of one that is in use, is closed to save memory, `30` if not set, `0` for never |
| `MINDOODB_DEFAULT_STORE_TYPE` | how new tenants are stored: `sqlite` (the default), `file` or `inmemory` |
| `MINDOODB_TENANT_MAX_MB` | how many megabytes each tenant may store, in all its databases together. Not set, or `0`: no limit. A full tenant takes nothing new until documents are purged. Its directories still work, so that people can be removed. What this server fetches from other servers is not refused |
| `MINDOODB_ENCRYPT_STORES` | `on` encrypts the stores with SQLCipher as well. A server for Node.js cannot open them then |
| `MINDOODB_ALLOW_INSECURE_SYNC_URLS` | `1` lets servers sync with each other without HTTPS, for tests |
| `MINDOODB_IROH_RELAYS` | for [direct connections](#reachable-without-a-public-address): `off`, `local`, or the address of your own relay |

The first lines of [`crates/server/src/main.rs`](crates/server/src/main.rs) name all of them.

### Rate limits

In a minute, a person at one address may log in 120 times and send 3,000 sync requests; an address may send 30 administrative ones. Whoever is over it gets the status 429, and the
SDKs wait and try again. To change it, add this to `config.json` and restart:

```json
"rateLimits": { "sync": { "windowMs": 60000, "max": 6000 } }
```

There are `system`, `auth`, `sync`, `timestamps`, `device` and `global`. `device` is how often an address may ask which tenants a device is in, 10 times a
minute if not set. Whoever waits to be let in asks that again and again, so raise it if many are to join in the same Wi-Fi.

Asking to join through an invitation link has limits of its own, also in `config.json`:

```json
"joinRequests": { "maxRequestsPerIpPerHour": 50 }
```

| Setting | What it does | Not set |
|---|---|---|
| `maxRequestsPerIpPerHour` | how many requests to join one address may send in an hour, for all tenants together | 5 |
| `maxPendingPerTenant` | how many may wait for an answer in one tenant | 500 |
| `maxPendingServerWide` | and in all open tenants of the server together | 10,000 |

People behind the same address share the first one: everybody in one Wi-Fi, and with IPv6 everybody in the same /56 network. If more than five
of them are to join at a meeting or in an office, raise it before. Requests that nobody answers expire after 14 days.

## Reachable without a public address

A server at home or in an office often has no public address. With [Iroh](https://www.iroh.computer/) it can be reached nevertheless: directly if the networks
allow it, and otherwise through a relay, which cannot read anything. Turn it on in `config.json`, and restart:

```json
"iroh": { "enabled": true, "secretKeyPath": "iroh-secret.key" }
```

After some seconds the log has a line `direct connections: endpoint …, ticket …`. The ticket with `iroh:` in front of it takes the place of the server's address. It is no secret and gives no
rights. HTTP goes on working beside it. Unless you set `MINDOODB_IROH_RELAYS`, the public relays of Iroh are used, which are meant for trying out.

## Several servers

Servers can mirror tenants, so that one may fail. Each has every tenant that both know, and cannot read it.

1. Set up both servers, with the same system administrator in both `config.json`, and with `"cluster": { "autoSync": true }`.
2. Introduce them to each other. It asks for the administrator's password:

   ```sh
   mdb add-to-network --new-server https://sync2.example.com --servers https://sync1.example.com --identity system-admin-….identity.json
   ```
3. Publish the **same** tenant to both, by calling `publish` with each address. The data follow by themselves.

## Files in the data directory

`install.sh` creates it beside the checkout, as `../mindoodb-rs-data`, unless `DATA_DIR` says otherwise.

| Path | Content |
|---|---|
| `.server_unlock` | the password of the server's identity. **Without it the server cannot be restored** |
| `server/server.identity.json` | the name and keys of the server, encrypted with that password |
| `server/config.json` | who may administer, limits, direct connections |
| `server/server.keybag` | a key of each tenant with which the server reads who its members are, encrypted with that password |
| `server/trusted-servers.json` | the servers it mirrors with |
| `server/<tenant>/` | the encrypted entries of a tenant, and the public keys of its administrator |
| `backups/`, `caddy/` | the backups, and the certificates |

## If something does not work

```sh
./install.sh status                     # containers, version, certificate
./install.sh dns-check                  # the DNS records, as others see them
docker compose logs -f mindoodb         # the log of the server
```

| What you see | Reason |
|---|---|
| `publish` says "System admin principal not found" | no identity file was given, or its name or key is not in `config.json`, or the server was not restarted after the change |
| `publish` says "AES-GCM authentication failed" | the password does not belong to the identity file |
| `publish` says "insufficient capabilities" | there is no rule that lets this person create this tenant |
| "Forbidden: system admin IP not allowed" | your address is not in `MINDOODB_ADMIN_ALLOWED_IPS` |
| "The tenant is full" | it stores as much as `MINDOODB_TENANT_MAX_MB` allows. Deleting documents does not help, only purging them does |
| "Too many … requests" | a [rate limit](#rate-limits). Behind a proxy of your own, check `MINDOODB_TRUST_PROXY` |
| a web app cannot connect, others can | its address is not in `MINDOODB_CORS_ORIGIN` |
| no certificate | port 443 is not reachable from outside, or the DNS records are wrong or go through a proxy of the provider |
