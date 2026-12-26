# Laboratory

Two stock RustDesk 1.5.5 arm64 Linux clients and stock server 1.1.16 on an internal Docker network. No published ports, no internet route. Images and the client package are pinned by checksum. It needs a computer with arm64 and Docker. The results and everything that it builds are in `target/`.

    ./lab.sh up                # downloads the client the first time
    ./configure.sh
    ./cases.sh direct relay restart wrong-password wrong-key offline no-internet
    ./lab.sh down              # removes the containers and their volumes

A session counts as working only when text typed in the window of the controller creates a file on the target.

`LAB_HBBS=1 LAB_RELAYS=1 ./cases.sh relay-regions` adds a second relay and checks that a session goes through the relay of its region (both relays are the hbbr of this repository), through the other one while that relay is stopped, and back again.

The checks below need the real management service. `management.sh` starts it with a disposable database and synthetic accounts, connects both clients to it, runs the command and stops the service. Each check starts from a new laboratory (`down`, `up`, `configure.sh`). `PICTURES=folder` keeps pictures of the client window. The scripts find the fields by their place on the test screen.

| Command | What it checks |
|---|---|
| `./management.sh python3 enroll.py` | Enrollment and assignment of machines with the commands of the client, revoked and too weak tokens |
| `./management.sh python3 second_factor.py app` or `email` | Sign-in with a password and a code |
| `./management.sh python3 keycloak.py` | Sign-in through Keycloak, which runs in a container of its own |
| `./management.sh python3 directory.py` | Sign-in with a name of OpenLDAP, outage of the directory, groups and removed persons |
| `./management.sh python3 saved_password.py` | Sessions with a device password from an address book |
| `./management.sh python3 admission.py [case ...]` | Allowed and refused connections. Cases: baseline, owner, refused, role, device, together, outage |

`admission.py`, `saved_password.py` and `LAB_HBBS=1 ./cases.sh` need the hbbs of this repository instead of the stock one. `./build-hbbs.sh` builds it, and the hbbr for the region check.

## Not tested here

Clipboard, audio, relay outage during a session, reconnect inside an open session, side switching, NAT traversal across real networks, amd64, Wayland, and Windows, macOS, Android or iOS endpoints. The checks of strategies, device logs and a changed device ID need a client built from the ProteoDesk sources and are not part of this laboratory yet.

GitHub Actions runs the laboratory at night and by hand: `.github/workflows/proteodesk-laboratory.yml`.
