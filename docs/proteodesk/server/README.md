# ProteoDesk server guide

| | |
|---|---|
| Audience | Server operators |
| Status | Built from source. ProteoDesk has no server release yet |
| Tested | Stock RustDesk server 1.1.16 containers with stock client 1.5.5, Linux arm64, on an isolated network. Management API and console: macOS arm64 and Linux with PostgreSQL 17 and Caddy 2. Relay regions, the update helper, backup and restore: containers on Linux |
| Last verified | 2026-12-26 |

This repository starts from the RustDesk server source. It holds the ID server `hbbs`, the relay server `hbbr`, the management API and the web console. All of them can be built from source. The [installation guide](../../../management/deploy/README.md) builds them and starts them on one Linux computer with Docker Compose. There are no ready packages or images yet.

## Run the stock servers for a test

Prerequisites: Docker with Compose, and permission to run containers. This file is for an isolated test. It publishes no ports, so other machines cannot reach it.

1. Save this as `compose.yaml`:

   ```yaml
   services:
     hbbs:
       image: rustdesk/rustdesk-server@sha256:8ecdab65deb7c84652a626380e31d11a8f1fbafd97916d57f95c20628f943c00
       command: ["hbbs", "-r", "hbbr:21117", "-k", "_"]
       volumes: ["server-data:/root"]
       networks: [lab]
     hbbr:
       image: rustdesk/rustdesk-server@sha256:8ecdab65deb7c84652a626380e31d11a8f1fbafd97916d57f95c20628f943c00
       command: ["hbbr", "-k", "_"]
       volumes: ["server-data:/root"]
       networks: [lab]
       depends_on: [hbbs]
   volumes:
     server-data:
   networks:
     lab:
       internal: true
   ```

2. Run `docker compose up -d`.
3. Run `docker compose ps`. Expected result: `hbbs` and `hbbr` are running.
4. Run `docker compose cp hbbs:/root/id_ed25519.pub .` to copy the public key. Clients need the text in this file.

`-k _` makes the servers use the generated key pair. A client with a wrong key is refused with `Key mismatch`.

## Protect the key

The data volume holds `id_ed25519` (private key), `id_ed25519.pub` (public key) and `db_v2.sqlite3` (device registrations). Never share `id_ed25519`. If the key pair is lost, every client must get the new public key.

## Force relayed sessions

Set the environment variable `ALWAYS_USE_RELAY=Y` on `hbbs` and recreate the container.

## Problems

| Symptom | Cause and action |
|---|---|
| Client shows `Remote desktop is offline` just after a restart | Devices count as offline until their next heartbeat. In the test this took up to 32 seconds. Try again. |
| `Key mismatch` | The client has another public key. Copy the current one again. |

## Run the management API for a test

The API holds the accounts, sessions, reported devices, address books and audit log. The console and the stock clients use it. It speaks plain HTTP and listens on `127.0.0.1:21114` by default. Do not expose it to a network without a TLS proxy.

Prerequisites: Rust 1.100 or newer, a C compiler, Docker and `curl`. Run all steps in one terminal, in the folder `management/api`.

1. Start a temporary database. Its data is lost when the container stops.

   ```sh
   docker run -d --rm --name proteodesk-test-db -e POSTGRES_PASSWORD=change-me -p 127.0.0.1:55432:5432 postgres:17-alpine
   export DATABASE_URL=postgres://postgres:change-me@127.0.0.1:55432/postgres
   ```

2. Build the program: `cargo build --release --locked`
3. Create the setup code: `./target/release/proteodesk-management setup-code`. It creates the tables, prints one code and exits. The code works once and expires after 24 hours. A new code replaces the old one.
4. Start the API in the background: `./target/release/proteodesk-management serve &`
5. Create the first administrator. Replace `CODE` and the password, which needs at least 12 characters:

   ```sh
   curl -H 'content-type: application/json' -d '{"code":"CODE","username":"admin","password":"REPLACE-THIS-PASSWORD"}' http://127.0.0.1:21114/admin/v1/setup
   ```

   Expected result: a reply with `"is_admin":true`. A second try with the same code is refused.
6. Run `curl http://127.0.0.1:21114/admin/v1/health`. Expected result: `{"status":"ok"}`.
7. Stop the API with `kill %1` and the database with `docker stop proteodesk-test-db`.

| Setting | Meaning |
|---|---|
| `DATABASE_URL` | PostgreSQL address. Required. Treat it as a secret |
| `PROTEODESK_LISTEN` | Address and port of the API. Default `127.0.0.1:21114` |
| `PROTEODESK_TRUSTED_PROXY` | IP address of your reverse proxy, as the API sees it. Set it only when a proxy is in front. The API then takes the client address from the last `X-Forwarded-For` entry of requests from that address |
| `PROTEODESK_SERVICE_SECRET` | Lets the ID server ask who may connect. At least 32 characters. Without it, these questions are refused. See [connections](#let-the-server-decide-who-may-connect) |
| `PROTEODESK_SECRETS_KEY_FILE` | File with the key that seals stored secrets. See [the key for secrets](#create-and-change-the-key-for-secrets) |
| `PROTEODESK_MAIL_CA_FILE` | File with certificates in PEM format. The API trusts them for the mail server, in addition to those of the operating system. Only for your own certificate authority |
| `PROTEODESK_PUBLIC_ADDRESS` | The `https://` address where people and clients reach the console and the API, for example `https://remote.example.com`. Enter the same text as **API server** in the clients. Sign-in with a provider needs it |
| `PROTEODESK_PROVIDER_CA_FILE` | File with certificates in PEM format. The API then trusts only these for sign-in providers and the LDAP directory, and no longer those of the operating system. Only for your own certificate authority |
| `PROTEODESK_MAX_BOOK_ENTRIES` | Most entries in one address book, personal ones included. A number above 0. Default: no limit |
| `PROTEODESK_UPDATE_FOLDER` | Folder for releases. Without it, no release can be added. See [releases](#provide-releases) |
| `PROTEODESK_UPDATE_ROOT_FILE` | Root of trust for releases, a JSON file. Needed with `PROTEODESK_UPDATE_FOLDER` |
| `PROTEODESK_HELPER_SOCKET` | Socket of the update helper. Without it, the console cannot update the server. See [the update helper](#update-the-server-with-the-helper) |

Without `PROTEODESK_TRUSTED_PROXY`, everyone behind the proxy shares one address for the sign-in limit. Never set it to an address that other people can send from.

After 10 failed sign-ins for one user name from one address, that pair must wait up to 15 minutes.

A lower `PROTEODESK_MAX_BOOK_ENTRIES` deletes nothing. A book above it only takes no new entries.

The audit log holds who created, shared, renamed or deleted a shared address book. It does not hold changes of entries and tags in any address book. Device passwords that a client sends with an address book entry are stored only when an administrator [allows it](../web/README.md#save-device-passwords-in-address-books).

The audit log also holds the IP address of the client for each sign-in and for each refused sign-in of a known account. An IP address can be personal data, and these records have no end date.

The audit log cannot be changed through the API. The database owner can still remove that protection, so limit who has the database password.

The API deletes connections, file transfers and alarms after 180 days, once an hour while it runs. An administrator changes this time in the [console](../web/README.md#read-the-logs). It never deletes the log of administrators, so watch the size of the database.

## Get back in as administrator

Use this when no administrator can sign in any more, for example after a lost password. You need a shell on the server and the `DATABASE_URL` of the API. The API can keep running.

1. Run `./target/release/proteodesk-management recover-admin admin`. Replace `admin` with the user name of a global administrator. It prints one code. Nothing has changed yet.
2. Open `/invite` in the console within one hour. Enter the code and a new password.

Expected result: **Your password is set**. All earlier sessions of this account have ended, its second factor is removed, and a disabled account is enabled again. The code works once, and a new code replaces the old one. The audit log shows both steps. API tokens of the account keep working. Revoke them in the console if someone else may know them.

Anyone who can run this command can become an administrator. Limit who has a shell on the server and the database password.

## Create and change the key for secrets

Secrets that the API must read again are sealed in the database with a key from a file. The second factor of accounts and the sign-in providers need this key. Without the file nobody can set up a second factor and no provider can be added.

Create the key. Only the account of the API may read the file:

```sh
(umask 077 && ./target/release/proteodesk-management secrets-key > secrets.key)
export PROTEODESK_SECRETS_KEY_FILE="$PWD/secrets.key"
```

Back up this file, but not together with the database. Whoever has both can read the secrets. Without the key they are lost and have to be entered again.

To change the key:

1. Put a new key in the first line and keep the old one below it:

   ```sh
   (umask 077 && ./target/release/proteodesk-management secrets-key > new.key && cat secrets.key >> new.key && mv new.key secrets.key)
   ```

2. Restart the API, so that it uses the new key.
3. Run `./target/release/proteodesk-management reseal-secrets`. It prints how many secrets it sealed again. If it stops, run it again.
4. Delete the old line from the file and restart the API.

The API does not start when a key is missing that the database still needs. The message names the missing key by a short ID, never the key itself.

## Let the server decide who may connect

The changed `hbbs` in this repository can ask the management API before every connection. The API decides from the owner, the groups and the control roles, see [who may connect](../web/README.md#decide-who-may-connect). Without the two settings below, `hbbs` asks nobody and works like the stock server.

Prerequisites: `hbbs` runs with its private key (`-k _`), and every person signs in to the client with their account.

1. Build it in the top folder of the repository: `cargo build --locked --release -p hbbs --bin hbbs`
2. Create one long random secret, for example with `openssl rand -hex 32`.
3. Start the management API with this secret in `PROTEODESK_SERVICE_SECRET`.
4. Give each device an owner, or a device group and a control role. Devices without an owner refuse everyone after the next step.
5. Start `hbbs` with both settings:

| Setting of `hbbs` | Meaning |
|---|---|
| `PROTEODESK_ADMISSION_URL` | Full address of the question, for example `http://api.internal:21114/internal/v1/admission` |
| `PROTEODESK_ADMISSION_SECRET` | The same secret as in step 2 |

Expected result: the log of `hbbs` says `connection admission: on`. A client without an account gets `Sign in to your account to connect to this device.`

- With only one of the settings, or without the private key, `hbbs` does not start.
- When the API gives no valid answer within 2.5 seconds, nobody can open a new connection. The client shows `The server cannot check this connection now. Try again later.` Open sessions go on.
- The question holds the secret and the account token of the caller. Keep an `http` address on an internal network that clients cannot reach, or use `https`. The public proxy must not forward `/internal`.
- A device that accepts direct IP access takes connections that `hbbs` never sees. Switch that off on managed devices.
- The Android client does not follow the limits of a control role. It still follows the decision to connect or not.
- **Switch sides** inside a session is refused.

To go back, start `hbbs` without both settings. A stock client that is signed in to an account can then not connect over TCP and shows `Failed to secure tcp`, as with the stock `hbbs`. Sign out of the account in the client first.

## Prefer relays by region

With several relays, the changed `hbbs` can prefer those near the devices. Without this option it works as before.

1. Write a file, for example `regions.json`:

   ```json
   {
     "regions": [
       { "name": "west", "networks": ["10.1.0.0/16"], "relays": ["relay-west.example.com:21117"] },
       { "name": "east", "networks": ["10.2.0.0/16"], "relays": ["relay-east.example.com:21117"] }
     ]
   }
   ```

2. Start `hbbs` with all relays and the file: `hbbs -k _ -r relay-west.example.com:21117,relay-east.example.com:21117 --relay-regions regions.json`

Each relay in the file must be written exactly as in `-r`. A file with an error stops the start and names the error.

The network of the controlled device decides, then the network of the caller. The most specific network counts. When no relay of the region can be reached, `hbbs` gives any other relay that can. A session does not move to another relay: it breaks with its relay, and the next connection gets one that works.

## Provide releases

There is no ProteoDesk release and no signing key yet, so this part has been tested only with test keys.

The API takes a release only from a folder on the server and only with valid signatures.

1. Set `PROTEODESK_UPDATE_FOLDER` to a folder that only the account of the API can change, and `PROTEODESK_UPDATE_ROOT_FILE` to the root of trust. Restart the API.
2. Copy the folders `metadata` and `targets` of the release into the folder `incoming` in it.
3. Add the version in the console, see [releases](../web/README.md#add-a-release).

Do not change the other folders. The protection against older releases depends on them.

## Update the server with the helper

The helper replaces the containers of the server on a Linux host with Docker Compose. It makes a backup, tests it, replaces the containers, checks them and goes back when a step fails. It was tested with containers and test keys. It has not been tested on a real host with `systemd`.

It needs a folder with `compose.yaml` and `images.env`, and runs as `root`. The file `management/deploy/proteodesk-helper.service` is the service for `systemd`.

| Setting | Meaning |
|---|---|
| `PROTEODESK_INSTALLATION` | Folder with `compose.yaml` and `images.env` |
| `PROTEODESK_HELPER_CALLER` | User ID of the management service. Nobody else except `root` gets an answer |
| `PROTEODESK_HELPER_FOLDER` | Folder for releases, backups and the history. Closed for other users |
| `PROTEODESK_UPDATE_ROOT_FILE` | Root of trust for releases |
| `PROTEODESK_HELPER_SOCKET` | Socket. Default `/run/proteodesk-helper/helper.sock`. Give the API the same value |

On the host, `proteodesk-helper status` and `proteodesk-helper history` show the state, `check <version>` tests a release, `apply <version>` installs it and `recover <update>` goes back.

- Sessions over the relay of this server break during an update. The console can limit updates to a [maintenance window](../web/README.md#update-the-server). `proteodesk-helper` on the host does not wait for it.
- Data that is stored after the backup is lost when the database is restored.
- The helper does not update itself and does not put back the files of `hbbs`.

## Back up and restore

`management/deploy/backup.sh` and `management/deploy/restore.sh` save and restore a whole server on a Linux host with Docker Compose. Keep both next to `recovery.sh` and run them as `root`. They need the folder of the helper: `compose.yaml`, `.env`, `images.env`, `keys` and `data`, with the services `database`, `management`, `hbbs` and `hbbr`. The key for secrets is `keys/secrets.key`, and the key pair of the server, `id_ed25519` and `id_ed25519.pub`, is in `data` or `keys`. A server in another form has to be brought into this form first.

```sh
backup.sh --installation /srv/proteodesk --to /backup/server --sealing-key-to /vault/proteodesk
```

- The backup is a folder `proteodesk-<time in UTC>` with the database, the files, the number of rows of every table and checksums. The key for secrets goes to the other folder as `proteodesk-<time in UTC>.key`. Bring it to another place than the backup.
- The backup holds the private key of the server and the password of the database. Store it where nobody else can read it. Checksums find damage. They do not stop somebody who can change the backup.
- The services `management` and `hbbs` stop while the data is copied, then start again. The script then loads the copy into a second database and counts its rows. So the host needs free space for a second copy.
- Container images are not in the backup, only their names. The script lists other files of the folder that it did not save.
- Do not run a backup or a restore during an update.

```sh
restore.sh --backup /backup/server/proteodesk-<time> --installation /srv/proteodesk --sealing-key /vault/proteodesk/proteodesk-<time>.key
```

The script checks the backup and the key before it writes anything. It refuses a folder or a Compose project that is in use. With `--replace` it replaces them, keeps the files as `<folder>.replaced-<time>` and the database as `proteodesk_replaced`, and goes back when a step before the exchange of the databases fails. Delete both when you no longer need them, because they hold secrets too. Use the folder name of the original server, unless `compose.yaml` sets a project name.

A restored server only loses access compared with the backup, so what was ended or blocked since then does not come back:

- All sessions, API tokens, recovery codes and codes for invitations end. Everybody signs in again. Create new API tokens and recovery codes.
- With `--replace`, accounts and devices that are disabled, suspended by the directory or missing in the replaced database are disabled.
- With `--replace`, an account whose password, provider, email address or authenticator app changed after the backup needs a new invitation. No newer password is taken over. A device with a newer key, another owner or another device group is disabled. Enroll it again when its key changed, then enable it.
- With `--replace`, group members, administrator rights, shares, access to device groups and saved device passwords stay only where the replaced database has the same ones.
- With `--replace`, a control role forbids what either database forbids. Members of a group see each other, and personal or shared passwords may be saved, only when both databases allow it.
- With `--replace`, the script stops when a sign-in provider or the directory was changed or removed after the backup, and names it. With `--accept-providers` it goes on: accounts of the backup can sign in through it again, but nobody new can sign up. Check these providers, then allow sign-up again.
- The script prints how many accounts and devices are concerned. When no administrator could sign in after this, it stops and goes back.
- In an empty environment nobody can know who was disabled after the backup. The script warns about it. Check accounts, devices, groups and shares at once.
- All settings and policies that do not directly give a person or a device a right are those of the backup, because that is the purpose of a restore: connection rules, strategies, update policies, the rule who needs a second factor, mail settings and the IDs of devices. An administrator has to check them after every restore.
- `--keep-access` is only for an empty environment. It keeps the sessions, API tokens and codes of the backup, also those that were ended or used since. Use it only when nothing of this kind changed.

To go back to the version from before an update, or after an interrupted migration, restore the backup from before it with `--replace`. An older version does not start with a newer database.

## Assign devices from a script

The program `proteodesk` gives devices an owner, a device group or an entry in a shared address book. It is built together with the API and works from any computer that reaches the server.

Prerequisites: an API token with the right for the task, from the console, and a device that is already in the device list.

1. Set the address: `export PROTEODESK_URL=http://127.0.0.1:21114`. Any address outside this computer must start with `https://`.
2. Enter the token without showing it, in `bash` or `zsh`: `read -rs PROTEODESK_TOKEN && export PROTEODESK_TOKEN`
3. Assign the device. Leave out the options that you do not need:

   ```sh
   ./target/release/proteodesk assign 123456789 --user alice --device-group "Lab machines" --address-book "Lab book" --tag lab
   ```

   Expected result: `123456789 is assigned as requested.` Repeating the command changes nothing.

The account, the device group and the address book must exist. The address book entry can also be for an ID that is not in the device list. If one part is refused, nothing is changed.

| Exit code | Meaning |
|---|---|
| 0 | Done |
| 1 | Refused or not reachable. The reason is printed |
| 2 | Wrong options |

The program uses the certificates that the operating system trusts. It never takes the token as an option, because other people on the computer can read the options of a running program.

The database keeps only a hash of each token. The audit log names the token behind each enrollment, owner and device group change.

## Run the console for a test

The console is a folder of static files. The proxy serves it together with the API under one HTTPS address. The steps below use a certificate that browsers do not trust, for your own computer only.

Prerequisites: steps 1 to 3 of the previous section, Node.js 26 with npm, and Docker Desktop. Use the same terminal, in the folder `management/api`.

1. Build the files: `(cd ../web && npm ci && npm run build)`. Expected result: the folder `management/web/out` exists.
2. Start the API for use behind a proxy: `PROTEODESK_TRUSTED_PROXY=127.0.0.1 ./target/release/proteodesk-management serve &`
3. Start the proxy:

   ```sh
   docker run -d --rm --name proteodesk-test-proxy -p 127.0.0.1:8443:8443 \
     -e PROTEODESK_SITE=https://localhost:8443 -e PROTEODESK_API=host.docker.internal:21114 \
     -v "$PWD/../web/Caddyfile:/etc/caddy/Caddyfile:ro" -v "$PWD/../web/out:/srv:ro" caddy:2-alpine
   ```

4. Open `https://localhost:8443/setup/` and accept the certificate warning. Continue with the [web administration guide](../web/README.md).
5. Stop the proxy with `docker stop proteodesk-test-proxy`, then stop the API and the database as in the previous section.

A server for real use needs a host name with a trusted certificate. That setup has not been tested yet.

## Not available yet

There is no ProteoDesk release, no signing key and no download of releases from the internet. Server updates from an image file without a network are not possible yet. Neither `hbbs` nor the management service asks anyone for a new version. The stock `hbbs` source asks `api.rustdesk.com`, and ProteoDesk leaves that out.

TLS with a trusted certificate, a reverse proxy on Linux, public network ports, and health checks have no tested ProteoDesk procedure. For the options of `hbbs` and `hbbr` see [environment variables](../../environment-variables.md).
