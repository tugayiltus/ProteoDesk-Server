# Install a ProteoDesk server

These steps install a new server on one Linux computer with an amd64 or arm64 processor. Every pull request that changes
them runs exactly these commands on both processors. Tested on Ubuntu 24.04.

The computer needs:

- Docker Engine and Docker Compose 2.35.0 or later, and a user who may use Docker and `sudo`
- `git` and `openssl`
- 5 GB of free storage for the server, and about 15 GB more while the images are built
- a name in DNS that leads to it, here `desk.example.com`. Write your own name in every command
- these ports open for browsers and devices:

| Port | For |
| --- | --- |
| 443/tcp | console and management service |
| 21115/tcp, 21116/tcp, 21116/udp | ID server (hbbs) |
| 21117/tcp | relay (hbbr) |

The database and the management service have no port of their own outside. Port 80 is not used.

## Get the source

```bash
git clone --recurse-submodules https://github.com/tugayiltus/ProteoDesk-Server.git
cd ProteoDesk-Server
```

Run the next commands in this folder.

## Build the images

```bash
management/deploy/build-images.sh
```

This takes about 20 minutes and uploads nothing.

## Get a certificate

Take a certificate for the name from the authority that you use: one PEM file with the certificate and its intermediate
certificates, and one with its private key, without a password. The server does not ask an authority itself.

For a trial or a closed network you can be the authority. Every browser and device then has to trust
`../certificate/authority.crt`.

```bash
mkdir -m 700 ../certificate
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 3650 -subj "/CN=Private authority" \
    -keyout ../certificate/authority.key -out ../certificate/authority.crt
openssl req -new -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -subj "/CN=desk.example.com" \
    -addext "subjectAltName=DNS:desk.example.com" -addext "basicConstraints=critical,CA:FALSE" \
    -addext "extendedKeyUsage=serverAuth" -keyout ../certificate/server.key -out ../certificate/server.csr
openssl x509 -req -in ../certificate/server.csr -CA ../certificate/authority.crt -CAkey ../certificate/authority.key \
    -days 365 -copy_extensions copy -out ../certificate/server.crt
```

## Prepare the server

```bash
sudo management/deploy/setup.sh --address desk.example.com \
    --certificate ../certificate/server.crt --certificate-key ../certificate/server.key
```

This makes the folder `/srv/proteodesk` with the settings, the secrets and a copy of the certificate, and prints no
secret. Another run changes nothing.

## Check the computer

```bash
sudo management/deploy/preflight.sh
```

It checks the version of Compose, the ports, the storage, the certificate, the permissions and the images. It changes
nothing, and its exit code is not 0 when it finds a problem.

## Start the server

```bash
cd /srv/proteodesk
sudo docker compose up -d
```

The server also starts again with the computer.

## Create the first administrator

```bash
cd /srv/proteodesk
sudo docker compose exec management proteodesk-management setup-code
```

Open `https://desk.example.com/setup` and enter the code. It works once, and there is no other code when an administrator
exists.

## Connect devices

Enter in the network settings of each client:

- ID server: `desk.example.com`
- API server: `https://desk.example.com`
- Key: the output of this command. It is the public key of the server

```bash
sudo cat /srv/proteodesk/data/id_ed25519.pub
```

## Change the server later

Run these commands in `/srv/proteodesk`.

- Send every session over the relay: add the line `PROTEODESK_ALWAYS_USE_RELAY=Y` to `.env`, then run
  `sudo docker compose up -d`. Two devices behind the same public address still connect directly if they can.
- Another network uses the addresses `172.31.253.0/24`: add the first three parts of a free network to `.env`, such as
  `PROTEODESK_SUBNET=172.31.200`, before the first start.
- New certificate: write the new files over `keys/server.crt` and `keys/server.key` with `sudo tee`, which keeps their
  owner and mode, then run `sudo docker compose restart console`.

`backup.sh` and `restore.sh` in this folder save and restore the server. `backup.sh --help` lists what they need. Keep
`data/id_ed25519`, `keys/secrets.key` and `.env` secret: with the first one somebody can pretend to be your server.
