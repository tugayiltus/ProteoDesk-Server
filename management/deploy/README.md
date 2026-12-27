# Install a ProteoDesk server

These steps install a new server on one Linux computer with an amd64 or arm64 processor. Every pull request that changes
them runs exactly these commands on both processors. Tested on Ubuntu 24.04.

The computer needs:

- Docker Engine and Docker Compose 2.35.0 or later, and a user who may use Docker and `sudo`
- `git` and `openssl`
- 5 GB of free storage for the server, and about 15 GB more while the images are built
- a name in DNS that leads to it, here `desk.example.com`. Write your own name in every command. Without a name, see
  [private LAN](#private-lan)
- these ports open for browsers and devices:

| Port | For |
| --- | --- |
| 443/tcp | console and management service. If a proxy has this port, see [existing proxy](#existing-proxy) |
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

It checks the version of Compose, the ports, a private address, the storage, the certificate, the permissions and the images. It changes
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

## Private LAN

A server that is only for one LAN needs no name and no public authority. Its address, here `192.168.77.10`, has to stay
the same, because every device stores it. Do the next two steps instead of "Get a certificate" and "Prepare the server",
and write the address wherever this guide has `desk.example.com`. All other steps are the same.

If the LAN has its own DNS, you can use a name such as `desk.lan` with the usual steps.

## Get a certificate for a private LAN

You are the authority, so every browser and device has to trust `../certificate/authority.crt`. Give away only this
file, and keep `authority.key` secret: with it somebody can pretend to be any website for these devices.

```bash
mkdir -m 700 ../certificate
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 3650 -subj "/CN=Private authority" \
    -keyout ../certificate/authority.key -out ../certificate/authority.crt
openssl req -new -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -subj "/CN=ProteoDesk server" \
    -addext "subjectAltName=IP:192.168.77.10" -addext "basicConstraints=critical,CA:FALSE" \
    -addext "extendedKeyUsage=serverAuth" -keyout ../certificate/server.key -out ../certificate/server.csr
openssl x509 -req -in ../certificate/server.csr -CA ../certificate/authority.crt -CAkey ../certificate/authority.key \
    -days 365 -copy_extensions copy -out ../certificate/server.crt
```

## Prepare the server in a private LAN

```bash
sudo management/deploy/setup.sh --address 192.168.77.10 \
    --certificate ../certificate/server.crt --certificate-key ../certificate/server.key
```

## Existing proxy

If a proxy on this computer already has the ports 80 and 443, it can pass the requests for `desk.example.com` on. Do the
next two steps instead of "Prepare the server". The devices still need the ports 21115 to 21117 of this computer itself,
because their traffic is not HTTP.

## Prepare the server behind a proxy

```bash
sudo management/deploy/setup.sh --address desk.example.com --proxy-port 8443 \
    --certificate ../certificate/server.crt --certificate-key ../certificate/server.key
```

The console now listens only on `127.0.0.1:8443`, with HTTPS. It takes the address of a client from the proxy, for the
audit log and the limit of failed sign-ins. Every program on this computer can use that port and is trusted like the
proxy, so do not pass the port on in another way.

## Connect the proxy

This is for nginx. The console and nginx use the same certificate here. nginx checks the one of the console: with a
certificate of a public authority, write `/etc/ssl/certs/ca-certificates.crt` instead of `authority.crt`.

```bash
sudo mkdir -p -m 700 /etc/nginx/proteodesk
sudo cp ../certificate/server.crt ../certificate/server.key ../certificate/authority.crt /etc/nginx/proteodesk/
sudo tee /etc/nginx/conf.d/proteodesk.conf <<'END'
server {
    listen 443 ssl;
    server_name desk.example.com;
    ssl_certificate /etc/nginx/proteodesk/server.crt;
    ssl_certificate_key /etc/nginx/proteodesk/server.key;
    location / {
        proxy_pass https://127.0.0.1:8443;
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_ssl_name desk.example.com;
        proxy_ssl_server_name on;
        proxy_ssl_verify on;
        proxy_ssl_verify_depth 2;
        proxy_ssl_trusted_certificate /etc/nginx/proteodesk/authority.crt;
    }
}
END
sudo nginx -t
sudo systemctl reload nginx
```

Another proxy has to do the same: pass on the name in `Host`, use the name for TLS to the console, and put the address
of the client at the end of `X-Forwarded-For`.

## Change the server later

Run these commands in `/srv/proteodesk`.

- Send every session over the relay: add the line `PROTEODESK_ALWAYS_USE_RELAY=Y` to `.env`, then run
  `sudo docker compose up -d`. Two devices behind the same public address still connect directly if they can.
- Another network uses the addresses `172.31.253.0/24`: add the first three parts of a free network to `.env`, such as
  `PROTEODESK_SUBNET=172.31.200`, before the first start.
- New certificate: write the new files over `keys/server.crt` and `keys/server.key` with `sudo tee`, which keeps their
  owner and mode, then run `sudo docker compose restart console`. A proxy in front needs the new files too.

`backup.sh` and `restore.sh` in this folder save and restore the server. `backup.sh --help` lists what they need. Keep
`data/id_ed25519`, `keys/secrets.key` and `.env` secret: with the first one somebody can pretend to be your server.
