# Client API compatibility

Contract: [client-api.yaml](client-api.yaml), the only definition of this API. Client version: 1.5.5. The columns for the stock client were checked by hand on 2026-12-22, the HTTP tests run on every pull request.

The simulator columns show that the client and the test double agree. The last column is the real ProteoDesk service from management/api with PostgreSQL.

## Results

| Operation | Simulator, HTTP tests | Stock client 1.5.5, Linux arm64, with the simulator | Same client with the ProteoDesk service |
|---|---|---|---|
| login-options, login with password | Pass | Pass, signed in from the client window | Pass, signed in from the client window |
| currentUser | Pass | Pass, sent after a client restart | Pass, session kept after a client restart |
| logout | Pass | Pass, window returned to Login | Pass, session revoked on the server |
| users, peers, device-group/accessible | Pass | Pass, own user and own devices shown | Pass in HTTP tests, lists not opened in the client |
| ab/settings, ab/personal, ab/shared/profiles, ab/peers, ab/tags | Pass | Pass, book entry and tag shown. The shared list was empty | Pass, own book and tag shown |
| sysinfo | Pass | Request valid. The device was accepted without a check, an option only for tests | Pass, device details stored, one row after a restart |
| heartbeat | Pass | Request valid. Only the empty reply was used | Pass, last-seen time updated |
| Login that needs an email code or TOTP | Pass, first step and a wrong code | Not tested | Pass in HTTP tests only, first step and a wrong code |
| Older single address book, GET and POST /api/ab | Pass | Not tested | Pass in HTTP tests only |
| sysinfo_ver | Pass | Not called. The source calls it only for the public rustdesk.com service | Pass in HTTP tests only |
| Address book writes | Not tested | Not tested, read from source | Pass for add, rename and delete of an entry. Tag changes in HTTP tests only |
| Audit | Pass | Not tested, read from source | Pass in HTTP tests only |
| Heartbeat replies with disconnect or strategy | Not tested | Not tested, read from source | Not part of these tests, see disconnects.rs and strategies.rs in management/api/tests |

Repeat with [run.sh](../tests/compat/run.sh) for the simulator and [contract.sh](../tests/contract.sh) for the service. [mutants.py](../tests/compat/mutants.py) breaks the simulator in 13 ways and the tests have to catch each one. [device_proof.py](../tests/device_proof.py) proves a device key to the service, written from [device-api.yaml](device-api.yaml) alone.

## Rules a server must follow

- Reply to address book writes and to logout with status 200 and an empty body. The client shows an error for any other address book write reply, even `{}`.
- Return the user object from currentUser without a wrapper.
- Count and page only what the caller may see. The client reads pages of 100 until it reaches the total.
- Send device IDs as text.
- Read bodies as JSON whatever the Content-Type says.

## Security limits of the stock client

- Heartbeat and sysinfo carry no sign-in token. An ID and uuid alone do not prove which device is calling. Policies, forced disconnects and device trust need a proof of the device key, see [device-api.yaml](device-api.yaml).
- Hiding a device in the API does not block a connection to its ID. The stock ID and relay servers do not ask the API.

## Open

Windows, macOS, Android and iOS clients, and every row marked not tested.
