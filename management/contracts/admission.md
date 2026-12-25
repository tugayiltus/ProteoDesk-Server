# Admission decision tables

The tests are in `management/api/tests/admission.rs`. The first matching row decides.

## Connection admission

| # | Caller session | Device | Relation of the account to the device | Decision | Logged reason |
| --- | --- | --- | --- | --- | --- |
| 1 | None, unknown, expired, revoked, or a console session | Any | Any | deny | `signed_out` |
| 2 | Valid, account disabled | Any | Any | deny | `signed_out` |
| 3 | Valid | Not registered | None | deny | `unknown_device` |
| 4 | Valid | Disabled | Any, also the owner | deny | `device_disabled` |
| 5 | Valid | Active | Owner | allow, no restrictions | `owner` |
| 6 | Valid | Active | Member of a user group with a control role for the device group | allow, with the restrictions of the role | `role` |
| 7 | Valid | Active | As 6, but the role forbids the requested connection type | deny | `role_forbids` |
| 8 | Valid | Active | Only sees the device: grant without a control role, address book, administration right, global administrator | deny | `no_grant` |
| 9 | Valid | Active | None | deny | `no_grant` |

- The owner account of a device can be disabled. Row 1 or 2 stops that account, row 6 still works for others.
- Grants go in one direction. A role for the devices of group B gives group B nothing.
- With several roles for the same device, an action is forbidden only when all of them forbid it.
- The caller gets one text for row 1 and 2 and one text for all other refusals, so nobody can probe which devices exist.
- Row 7 uses the connection type that the caller states. The device still enforces the role when the caller states a wrong type.

## Service

| Situation | Result |
| --- | --- |
| No or wrong service secret | 401, hbbs refuses |
| Management service without a secret | 404, hbbs refuses |
| Invalid request, error, timeout, unreachable service | No decision, hbbs refuses |

## Session actions

A control role lists forbidden actions: `keyboard`, `remote_printer`, `clipboard`, `file`, `audio`, `camera`, `terminal`, `tunnel`, `restart`, `recording`, `block_input`, `settings`, `privacy_mode`. Actions that are not listed keep the setting of the device. A role never switches on an action that the device has switched off.

| Connection type | Action it needs |
| --- | --- |
| `desktop` or not stated | None |
| `file_transfer` | `file` |
| `port_forward`, `rdp` | `tunnel` |
| `camera` | `camera` |
| `terminal` | `terminal` |

## Connection log

- Repeated requests of the same account for the same device within 60 seconds share one record, as long as no session was authorized and the decision is the same. The stock client sends up to three punch hole requests and then a relay request for one connection.
- Refusals without a valid session are recorded only for registered devices. Otherwise anyone could fill the database with invented IDs.
- Start and end come from the device. It must know the random audit reference that only hbbs sends to it. Repeated events change nothing.
