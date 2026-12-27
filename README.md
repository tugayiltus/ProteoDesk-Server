<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/proteodesk-banner-dark.svg">
  <img src="docs/images/proteodesk-banner.svg" alt="ProteoDesk" width="360">
</picture>

# ProteoDesk Server

Self-hosted management for remote desktop clients. This repository holds the ID server, the relay, a management service and a web console. It works without a cloud service, and sign-in providers, mail and updates are optional.

**There is no release yet.** Everything is built from source and tested on GitHub Actions. Do not use it in production.

| Part | Folder | What it does |
|---|---|---|
| ID server `hbbs` and relay `hbbr` | `src` | Help clients to find each other and carry the connection when a direct one is not possible. `hbbs` can ask the management service who may connect, and prefer relays by region |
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
- [Release guide](docs/proteodesk/release/README.md): verify a download, build from source, release checklist

The client is in [ProteoDesk](https://github.com/tugayiltus/ProteoDesk).

Found a security problem? Report it in private, see [the security policy](SECURITY.md).

## Build

- `hbbs`, `hbbr` and their tools, in the top folder: `cargo build --locked --release`
- Management service and console: see the [server guide](docs/proteodesk/server/README.md)
- Settings of `hbbs` and `hbbr`: see [environment variables](docs/environment-variables.md)

## License

AGPL-3.0, see [LICENSE](LICENSE). ProteoDesk Server contains a changed version of the [RustDesk server](https://github.com/rustdesk/rustdesk-server) and works with RustDesk clients too. It is an independent project, not made or supported by RustDesk.
