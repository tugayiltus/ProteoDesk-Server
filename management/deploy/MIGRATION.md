# Move from a RustDesk server

These steps move a RustDesk OSS server to a new [ProteoDesk server](README.md) on the same computer. The key pair and
every device ID stay, and the address too. So the clients find the new server without a change, and you can go back.
Every pull request that changes these steps runs exactly these commands, from the stock server 1.1.16 with devices made up
for the test, on Ubuntu 24.04 with amd64 and arm64.

**One thing does not stay the same: people have to sign in.** The old server lets everybody connect who has the key and
the password of a device. The new one first asks who you are, and refuses a session without an account. Plan time to do
[this step](#let-people-sign-in) on every client that starts sessions. Read also what
[else is different](LIMITS.md#after-a-move-from-rustdesk).

The commands use this example. Write your own values in every command:

| What | Example |
| --- | --- |
| address that the clients of the old server have | `desk.example.com` |
| folder with `id_ed25519` and `db_v2.sqlite3` of the old server | `/srv/rustdesk/data` |
| containers of the old server | `hbbs` and `hbbr` |
| administrator of the new server who gets the devices | `admin` |

All folders above that of the old server have to belong to root. For a server without containers, see
`management/deploy/oss-migrate.sh --help`. That way has a test only for the inventory.

## What you need

The programs read the old database with `sqlite3`, version 3.37 or later:

```bash
sudo apt-get install --yes sqlite3
```

## See what can move

The old server keeps running, and nothing changes:

```bash
sudo management/deploy/oss-inventory.sh --source /srv/rustdesk/data --hbbs hbbs --hbbr hbbr
```

The list names the version, the public key, the number of devices, the start options and what is not taken over. It ends
with `This server cannot move` and the reason when something stands against it.

The new server always asks clients for the key. If the list says `key=not required`, the move stops and says so. First
enter the key in all clients, then add `--accept-options` to the command of [the move](#move). If it names another port,
the clients would need a change, because the new server has the usual ports.

## Prepare the new server

Do these steps of [the installation](README.md) with the address of the old server: get the source, build the images, get
a certificate and prepare the server. Leave out "Check the computer" for now: it reports the ports that the old server
still uses. Then start only the console. It needs port 443, which the old server does not use:

```bash
cd /srv/proteodesk
sudo docker compose up -d --wait console
```

Now [create the first administrator](README.md#create-the-first-administrator), here with the user name `admin`.

You can [rehearse the move](#rehearse-the-move) already now, while the old server runs. Then you know about a problem
before anybody has to wait.

## Stop the old server

From here until the end of the move nobody can connect. The first command keeps the old server from coming back with the
next start of the computer:

```bash
sudo docker update --restart=no hbbs hbbr
sudo docker stop hbbs hbbr
```

## Make a backup of the old server

```bash
sudo management/deploy/oss-migrate.sh backup --source /srv/rustdesk/data --hbbs hbbs --hbbr hbbr --to /srv/rustdesk-backup
```

The backup has the private key of the server, so only root can read it. The move takes the data from it. If the old
server runs again later, the backup is too old: make a new one.

## Rehearse the move

```bash
sudo management/deploy/oss-migrate.sh rehearse --source /srv/rustdesk/data --hbbs hbbs --hbbr hbbr \
    --installation /srv/proteodesk --owner admin
```

It starts the new server without a network on a copy of the data, checks that every device and the key are there, and
says how long the import takes. It changes nothing.

Now that the old server stands still, also [check the computer](README.md#check-the-computer).

## Move

```bash
name=$(sudo ls /srv/rustdesk-backup | tail -n 1)
sudo management/deploy/oss-migrate.sh migrate --source /srv/rustdesk/data --installation /srv/proteodesk \
    --owner admin --backup "/srv/rustdesk-backup/$name"
```

`name` is the newest backup. The command starts the new server and compares its key and devices with the old ones. When
it was interrupted, run it again: it goes on where it stopped. The files of the old server stay as they are.

## Check the new server

```bash
sudo management/deploy/preflight.sh
cd /srv/proteodesk
sudo docker compose ps
sudo cat data/id_ed25519.pub
```

Every service has to be `healthy`, and the last line is the key that the clients already have. The clients register within
about a minute. In the console you see all devices of the old server. They belong to `admin` and are not verified.

## Let people sign in

1. Create an account for everybody who starts sessions.
2. Only the owner of a device may connect to it. In the console, give each device its owner, or put it into a device
   group and give a user group a role for that group.
3. In the network settings of each client, enter the API server `https://desk.example.com`. ID server and key stay.
   If you are the authority of the certificate, each client also has to trust `authority.crt`.
4. Everybody who starts sessions signs in to the client.

Without the third step a client looks for the management service at `http://desk.example.com:21114`, and nothing answers
there.

## Go back to the old server

This works as long as the folder of the old server and the backup are there:

```bash
name=$(sudo ls /srv/rustdesk-backup | tail -n 1)
sudo management/deploy/oss-migrate.sh back --source /srv/rustdesk/data --installation /srv/proteodesk \
    --backup "/srv/rustdesk-backup/$name" --start hbbs --start hbbr
sudo docker update --restart=unless-stopped hbbs hbbr
```

The old server runs again with its own data. Devices that came only after the move register there by themselves. The
console and its accounts stay, but `hbbs` and `hbbr` of the new server stand still. Do not start them: both servers use
the same ports.

**Everybody who signed in to a client has to sign out there.** A client that is signed in cannot start a session through
the old server. The API server can stay in its settings.

For another try later, begin again with [stopping the old server](#stop-the-old-server).

When you are sure that you do not go back, remove the containers, the folder and the backup of the old server. All of
them have the private key that the new server still uses.
