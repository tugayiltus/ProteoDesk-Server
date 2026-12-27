# Laboratory

Two stock RustDesk 1.5.5 arm64 Linux clients and the stock servers `hbbs` and `hbbr` 1.1.16 on an internal Docker network. No published ports, no internet route. Images and the client package are pinned by checksum. It needs a computer with arm64 and Docker. The results and everything that it builds are in `target/`.

    ./lab.sh up                # downloads the client the first time
    ./configure.sh
    ./cases.sh direct relay pairs restart wrong-password wrong-key offline no-internet
    ./lab.sh down              # removes the containers and their volumes

A session counts as working only when text typed in the window of the controller creates a file on the target.

The stock `hbbr` runs on one processor. On more of them it loses a pair when both sides of a relayed session arrive at the same moment, and the session then starts about 19 seconds late (fixed in this repository with #721). The case `pairs` opens 500 such pairs and allows no loss. With the stock servers it also prints how many `hbbr` loses on all processors.

`LAB_HBBS=1 LAB_RELAYS=1 ./cases.sh relay-regions` adds a second relay and checks that a session goes through the relay of its region (both relays are the hbbr of this repository), through the other one while that relay is stopped, and back again.

The checks below need the real management service. `management.sh` starts it with a disposable database and synthetic accounts, connects both clients to it, runs the command and stops the service. Each check starts from a new laboratory (`down`, `up`, `configure.sh`). `PICTURES=folder` keeps pictures of the client window. The scripts find the fields by their place on the test screen.

| Command | What it checks |
|---|---|
| `./management.sh python3 enroll.py` | Enrollment and assignment of machines with the commands of the client, revoked and too weak tokens |
| `./management.sh python3 second_factor.py app` or `email` | Sign-in with a password and a code |
| `./management.sh python3 keycloak.py` | Sign-in through Keycloak, which runs in a container of its own |
| `./management.sh python3 directory.py` | Sign-in with a name of OpenLDAP, outage of the directory, groups and removed persons |
| `./management.sh python3 saved_password.py` | Sessions with a device password from an address book |
| `./management.sh python3 admission.py [case ...]` | Allowed and refused connections. Cases: baseline, owner, refused, role, device, together, outage, password, disabled, reconnect, unmanaged |

`admission.py`, `saved_password.py` and `LAB_HBBS=1 ./cases.sh` need the hbbs of this repository instead of the stock one. `./build-hbbs.sh` builds it, and the `hbbr` that runs beside it.

`./delay.sh on` and `./delay.sh off` delay what the controller sends by 50 ms, and measure it. The tests use it where a session must take the direct way: the target tells the controller to connect shortly before it listens, and without a delay the controller can arrive too early and take the relay. It needs the kernel module `sch_netem`.

## Client built from source

The program is `proteodesk`, with settings in `/root/.config/proteodesk` and logs in `/root/.local/share/logs/ProteoDesk`. The previous client is from before that name and still has the program, settings and logs of RustDesk. `lab-client` runs the client of a machine, whichever it is.

The checks below need a client of ProteoDesk on the target. The controller stays a stock client. `./build-client.sh` builds the Rust part of the client from the public repository `tugayiltus/ProteoDesk` in a container. The commit is `CLIENT_COMMIT` in that script; change it there to test another one, or set `CLIENT_SOURCE=folder` to build a local source folder with its submodules. The first build takes long and needs more than 10 GB of free disk space.

    ./build-client.sh
    ./build-hbbs.sh            # only for logs.py
    ./lab.sh up
    ./lab.sh built             # puts the built client on the target
    ./configure.sh
    ./management.sh python3 strategy.py

| Command | What it checks |
|---|---|
| `./management.sh python3 strategy.py` | Strategies are fetched, applied, changed, rolled back, removed and reported, and only over a trusted certificate |
| `./management.sh python3 logs.py` | Ordered disconnects, file transfers in both directions, an interrupted transfer of 3 GB, and alarms in the logs of the service |
| `./management.sh python3 device_id.py` | A change of the device ID, also when it is interrupted at each step |
| `./management.sh python3 admission.py [case ...]` | The same cases as with a stock client, with `managed` in place of `unmanaged`: the service ends a session and changes the device ID |

Each of them starts from a new laboratory too (`down`, `up`, `built`, `configure.sh`). A container has no logind, so `logs.py` puts a stand-in for `loginctl` on the target.

## Mixed versions

The older client is `PREVIOUS_COMMIT` in `build-client.sh`, the older servers are `OLD_COMMIT` in `../standalone/run.sh`. The reasons for both are written there. The controller is a stock client in every case.

| Target | Servers | Commands after `up`, `built` and `configure.sh` |
|---|---|---|
| Client of ProteoDesk | stock, no management service | `./cases.sh direct relay restart wrong-password wrong-key offline` |
| Previous client, then the current one (`upgrade`) | this repository | `./build-client.sh client-previous`, `./lab.sh built client-previous`, then `./management.sh python3 admission.py owner upgrade owner managed` |
| Client of ProteoDesk | previous | `./previous-server.sh python3 admission.py owner managed` |

`upgrade` does what a user does: it starts the new client, which has settings of its own, stops it, runs `proteodesk --take-over-settings --replace`, and starts it again. The ID, the key, the strategy and the record in the service must be the same as before.

`previous-server.sh` replaces the programs in `target/hbbs`. Run `build-hbbs.sh` again before the next check of the current servers.

## A client without a server

`STANDALONE_CLIENT=built ../standalone/run.sh` also runs a client of ProteoDesk that nobody gives a server, and records every name and address outside that it asks for. There must be none. A stock client beside it does ask a public server, which shows that the record works.

## Not tested here

Clipboard, audio, relay outage during a session, side switching, direct connections by IP address, a client of ProteoDesk as the controller, NAT traversal across real networks, amd64, Wayland, and Windows, macOS, Android or iOS endpoints. The window of the ProteoDesk client is not tested either, because only its Rust part is built.

GitHub Actions runs the laboratory at night and by hand: `.github/workflows/proteodesk-laboratory.yml`.
