# ProteoDesk Server

Self-hosted management for remote desktop clients. This repository holds the ID server and the relay of RustDesk with some changes, a management service and a web console. It works without a cloud service, and sign-in providers, mail and updates are optional.

**There is no release yet.** Everything is built from source and tested on GitHub Actions. Do not use it in production.

| Part | Folder | What it does |
|---|---|---|
| ID server `hbbs` and relay `hbbr` | `src` | Like the RustDesk server. `hbbs` can also ask the management service who may connect, and prefer relays by region |
| Management service | `management/api` | Accounts, groups, devices, address books, connection rules, logs and updates. Rust and PostgreSQL |
| Web console | `management/web` | Administration in the browser. Next.js, served as static files |
| Update helper | `management/api`, `management/deploy` | Updates the containers of the server on their host and goes back when that fails |

## What works today

- Accounts, invitations, user groups, device groups and group administrators
- Second factor with an app or by email, sign-in with OpenID Connect or an LDAP directory. Microsoft Entra ID and Active Directory are not tested with the real services
- Personal and shared address books, with saved device passwords if an administrator allows them
- Rules for who may connect to which device, and logs of connections, file transfers and alarms
- Strategies, ID changes and ending sessions on devices with the ProteoDesk client
- API tokens and a command line tool
- Verified releases, update policies and server updates. They need signed releases, and none exist yet

## Guides

- [Server guide](docs/proteodesk/server/README.md): run and set up the services
- [Web administration guide](docs/proteodesk/web/README.md): use the console

The client is in [ProteoDesk](https://github.com/tugayiltus/ProteoDesk).

Found a security problem? Report it in private, see [the security policy](SECURITY.md).

ProteoDesk is an independent project and not made or supported by RustDesk. It uses the license of the RustDesk server, see [LICENSE](LICENSE). The text below comes from RustDesk and describes its server.

---

# RustDesk Server Program

[![build](https://github.com/rustdesk/rustdesk-server/actions/workflows/build.yaml/badge.svg)](https://github.com/rustdesk/rustdesk-server/actions/workflows/build.yaml)

[**Download**](https://github.com/rustdesk/rustdesk-server/releases)

[**Manual**](https://rustdesk.com/docs/en/self-host/)

[**Configuration & environment variables**](docs/environment-variables.md)

[**FAQ**](https://github.com/rustdesk/rustdesk/wiki/FAQ)

[**How to migrate OSS to Pro**](https://rustdesk.com/docs/en/self-host/rustdesk-server-pro/installscript/#convert-from-open-source)

Self-host your own RustDesk server, it is free and open source.

> [!IMPORTANT]
> **Need more features?** [RustDesk Server Pro](https://rustdesk.com/pricing.html) might suit you better.
>
> **Want to develop your own server?** Start with [rustdesk-server-demo](https://github.com/rustdesk/rustdesk-server-demo), a simpler starting point than this repository.

## How to build manually

```bash
cargo build --release
```

Three executables will be generated in target/release.

- hbbs - RustDesk ID/Rendezvous server
- hbbr - RustDesk relay server
- rustdesk-utils - RustDesk CLI utilities

You can find updated binaries on the [Releases](https://github.com/rustdesk/rustdesk-server/releases) page.

## Configuration

`hbbs` and `hbbr` can be configured with command-line flags, environment
variables, or an `.env` / config file. Run `hbbs --help` or `hbbr --help` to see
the available flags.

The most common options:

| Option | Flag | Env var | Applies to | Purpose |
| --- | --- | --- | --- | --- |
| Key | `-k` | `KEY` | hbbs, hbbr | `hbbs` loads/generates one by default |
| Bind address | `-b` | `BIND` | hbbs, hbbr | Local IP address to listen on (default: all interfaces; requires 1.1.17+) |
| Port | `-p` | `PORT` | hbbs, hbbr | Listening port (hbbs `21116`, hbbr `21117`) |
| Relay servers | `-r` | `RELAY-SERVERS` | hbbs | Override when the relay uses a different address or a non-standard port |
| Force relay | — | `ALWAYS_USE_RELAY` | hbbs | `Y` disables direct connections |
| Log level | — | `RUST_LOG` | hbbs, hbbr | e.g. `debug` (default `info`) |

See **[docs/environment-variables.md](docs/environment-variables.md)** for the
full list of variables, the file/flag/env precedence rules, database and relay
bandwidth tuning, Docker image variables, and examples.

## Installation

Please follow this [doc](https://rustdesk.com/docs/en/self-host/rustdesk-server-oss/)
