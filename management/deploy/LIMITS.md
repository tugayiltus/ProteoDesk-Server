# Known limits

What this version does not do, or what nobody has tested.

## Tested systems

- The server has been tested only on Ubuntu 24.04, with amd64 and arm64.
- A proxy in front has been tested only with nginx on the same computer.
- The server and the network of the clients have been tested only with IPv4.
- The tests run in containers and virtual machines, not with real network devices.

## Installation and updates

- There is no published release. You build the images yourself, or take a bundle that somebody built.
- A [bundle](README.md#install-without-the-internet) has no signature. Its checksums find damage, but they do not prove
  who made it.
- The server does not get or renew certificates. Renew yours by hand before it ends, see
  [change the server later](README.md#change-the-server-later). Nothing warns you: `preflight.sh` reports a certificate
  only when it is no longer valid.
- With `--proxy-port` every program on the server can use that port, and the server trusts it like the proxy. Such a
  program can claim any address for a client.
- Backups are not made regularly by themselves. During a [backup](BACKUP.md) nobody can start a session for some seconds.

## Sessions

- The clients of the project RustDesk work with this server. They cannot prove their identity, so their devices stay not
  verified, and strategies and other central commands do not reach them.
- When you disable an account, its open sessions go on. It cannot start a new one. The same is true for a role or a
  device that you take away.
- While the management service does not run, nobody can start a session. Open sessions go on.
- A session can run over the relay although a direct way is possible. This happens when the controlling side arrives
  before the other side listens. The session works, only the way is longer.
- Direct access by the IP address of a device does not pass this server when somebody switches it on in the client. The
  server neither allows nor records it.

## Data that stays

- The audit log has the IP address of everybody who signs in or tries to. These entries are never deleted, neither by age
  nor by hand, and they are also in its CSV export. An IP address can be personal data, so tell your users.
- The logs of connections, files and alarms are different: they are deleted after the number of days that you set, 180 at
  the start.

## After a move from RustDesk

What [the move](MIGRATION.md) does not take over, or what is different:

- People have to sign in before they start a session, and each client needs the API server.
- All devices belong to one administrator and are not verified.
- User, status, note and further details that the old database has for a device do not appear in the console.
- Address books and passwords that are stored in the clients stay there.
- A device whose ID is longer than 64 characters or has unusual characters is not in the console. It registers, but nobody
  can connect to it, because the server does not know the device.
- The new server always requires the key and has the ports 21115, 21116 and 21117. Other ports are possible only by a change
  of `compose.yaml`.
- The ports 21118 and 21119 of the old server, for clients in a browser, are not open.
- A server cannot move when its key is only in its start options and not in a file.
- Only version 1.1.16 of the old server has been tested.
