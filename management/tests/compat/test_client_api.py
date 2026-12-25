import json

import pytest
from jsonschema import ValidationError
from openapi_spec_validator import validate

from conftest import DEVICE

SYSINFO = {**DEVICE, "version": "1.5.5", "os": "Synthetic / 1", "hostname": "h", "cpu": "c", "memory": "1GB"}
READS = [
    ("POST", "/api/currentUser", DEVICE, None),
    ("GET", "/api/users", None, {"current": 1, "pageSize": 100}),
    ("GET", "/api/peers", None, {"current": 1, "pageSize": 100}),
    ("GET", "/api/device-group/accessible", None, {"current": 1, "pageSize": 100}),
    ("POST", "/api/ab/settings", None, None),
    ("POST", "/api/ab/personal", None, None),
    ("POST", "/api/ab/shared/profiles", None, {"current": 1, "pageSize": 100}),
]


# Contract

def test_contract_is_valid_openapi(contract):
    validate(contract.doc)


def test_every_operation_names_its_consumer_and_evidence(contract):
    for path, method, operation in contract.operations():
        assert operation["x-consumer"], path
        assert operation["x-evidence"] in {"simulator", "stock-client", "source"}, (path, method)


def test_contract_rejects_a_numeric_device_id(contract):
    page = json.dumps({"total": 1, "data": [{"id": 100000001}]}).encode()
    with pytest.raises(ValidationError):
        contract.check_response("GET", "/api/peers", 200, "application/json", page)


def test_contract_rejects_a_body_on_an_address_book_write(contract):
    with pytest.raises(AssertionError, match="empty body"):
        contract.check_response("PUT", "/api/ab/tag/update/g", 200, "application/json", b"{}")


# Sign-in

def test_login_works_without_a_json_content_type(api):
    reply = api.login("alice").json
    assert reply["type"] == "access_token"
    assert reply["user"]["name"] == "alice"


def test_login_never_returns_the_password(api):
    assert b"synthetic-a" not in api.login("alice").body


def test_wrong_password_and_unknown_user_look_the_same(api):
    wrong, unknown = api.login("alice", "nope"), api.login("nobody", "nope")
    assert (wrong.status, wrong.body) == (unknown.status, unknown.body)
    assert wrong.status == 401


def test_disabled_user_cannot_sign_in(api):
    assert api.login("dora").status == 401


@pytest.mark.parametrize("name, step", [("mail", "email_check"), ("totp", "tfa_check")])
def test_second_step_withholds_the_token(api, name, step):
    reply = api.login(name).json
    assert (reply["type"], reply["tfa_type"]) == ("email_check", step)
    assert "access_token" not in reply
    wrong = {"type": "email_code", "username": name, "secret": reply["secret"], "verificationCode": "000000", "tfaCode": "000000"}
    assert api.call("POST", "/api/login", wrong | DEVICE).status == 401


def test_login_options_name_the_providers(api):
    assert api.call("GET", "/api/login-options").json == ["oidc/Company"]


def test_provider_sign_in_waits_for_the_browser(api):
    started = api.call("POST", "/api/oidc/auth", {"op": "Company", **DEVICE, "deviceInfo": {"name": "pc"}}).json
    assert started["code"] not in started["url"]
    question = {"code": started["code"], **DEVICE}
    for _ in range(2):
        assert "No authed oidc is found" in api.call("GET", "/api/oidc/auth-query", query=question).json["error"]


def test_provider_sign_in_belongs_to_one_device(api):
    started = api.call("POST", "/api/oidc/auth", {"op": "Company", **DEVICE}).json
    for wrong in ({"id": "999"}, {"uuid": "other"}, {"code": "other"}):
        reply = api.call("GET", "/api/oidc/auth-query", query={"code": started["code"], **DEVICE, **wrong})
        assert reply.status == 401
        assert "No authed oidc is found" not in reply.json["error"]


def test_unknown_provider_is_refused(api):
    assert api.call("POST", "/api/oidc/auth", {"op": "Nobody", **DEVICE}).status == 404


def test_current_user_is_not_wrapped(api):
    assert api.call("POST", "/api/currentUser", DEVICE, api.token("alice")).json["name"] == "alice"


def test_logout_revokes_only_its_own_session(api):
    first, second = api.token("alice"), api.token("alice")
    assert api.call("POST", "/api/logout", DEVICE, first).status == 200
    assert api.call("POST", "/api/currentUser", DEVICE, first).status == 401
    assert api.call("POST", "/api/currentUser", DEVICE, second).status == 200


@pytest.mark.parametrize("method, path, body, query", READS)
def test_reads_reject_missing_invalid_and_expired_sessions(api, method, path, body, query):
    for token in (None, "not-a-token", api.token("erin")):
        assert api.call(method, path, body, token, query).status == 401


# Lists

@pytest.mark.parametrize("name, count, pages", [("carol", 0, 1), ("bob", 100, 1), ("alice", 101, 2)])
def test_device_paging(api, name, count, pages):
    rows, requested = api.pages("GET", "/api/peers", api.token(name), accessible="", status="1")
    assert (len({row["id"] for row in rows}), requested) == (count, pages)


def test_scope_is_applied_before_counting(api):
    rows, _ = api.pages("GET", "/api/peers", api.token("bob"))
    assert {row["user_name"] for row in rows} == {"bob"}


def test_users_are_scoped(api):
    rows, _ = api.pages("GET", "/api/users", api.token("bob"))
    assert [row["name"] for row in rows] == ["bob"]


def test_device_groups_match_the_devices(api):
    token = api.token("alice")
    groups, _ = api.pages("GET", "/api/device-group/accessible", token)
    devices, _ = api.pages("GET", "/api/peers", token)
    # The simulator has no groups. The management service has one, from management/tests/seed.py.
    assert {row["name"] for row in groups} == {row.get("device_group_name", "") for row in devices} - {""}


def test_page_past_the_end_is_empty(api):
    page = api.call("GET", "/api/peers", token=api.token("bob"), query={"current": 9, "pageSize": 100}).json
    assert page == {"total": 100, "data": []}


# Address books

def test_personal_book(api):
    token = api.token("alice")
    assert api.call("POST", "/api/ab/settings", token=token).status == 200
    guid = api.call("POST", "/api/ab/personal", token=token).json["guid"]
    rows, _ = api.pages("POST", "/api/ab/peers", token, ab=guid)
    tags = api.call("POST", f"/api/ab/tags/{guid}", token=token).json
    assert {tag for row in rows for tag in row["tags"]} <= {tag["name"] for tag in tags}
    assert [(row["hash"], row.get("password")) for row in rows] == [("synthetic-hash", None)]


def test_another_users_book_is_refused(api):
    guid = api.call("POST", "/api/ab/personal", token=api.token("alice")).json["guid"]
    bob = api.token("bob")
    query = {"current": 1, "pageSize": 100, "ab": guid}
    assert api.call("POST", "/api/ab/peers", token=bob, query=query).status == 403
    assert api.call("POST", f"/api/ab/tags/{guid}", token=bob).status == 403


def test_shared_book(api):
    rules = {}
    for name in ("alice", "bob", "carol"):
        token = api.token(name)
        books, _ = api.pages("POST", "/api/ab/shared/profiles", token)
        rules[name] = [book["rule"] for book in books]
        for book in books:
            assert (book["name"], book["owner"]) == ("Synthetic shared", "root")
            assert book["info"]["password"] == "synthetic-book-password"
            rows, _ = api.pages("POST", "/api/ab/peers", token, ab=book["guid"])
            assert [(row["id"], row["password"], row.get("hash")) for row in rows] == [("100000002", "synthetic-device-password", None)]
    assert rules == {"alice": [2], "bob": [1], "carol": []}


def test_legacy_server_answers_404_and_uses_one_book(legacy):
    token = legacy.token("alice")
    for path in ("/api/ab/settings", "/api/ab/personal"):
        assert legacy.call("POST", path, token=token).status == 404
    assert legacy.call("GET", "/api/ab", token=token).body == b"null"
    book = json.dumps({"tags": ["t"], "peers": [{"id": "1"}]})
    assert legacy.call("POST", "/api/ab", {"data": book}, token).body == b""
    assert legacy.call("GET", "/api/ab", token=token).json["data"] == book


# Devices

def test_sysinfo_replies_are_plain_text(api):
    assert api.call("POST", "/api/sysinfo", SYSINFO).body == b"SYSINFO_UPDATED"
    assert api.call("POST", "/api/sysinfo", {**SYSINFO, "id": "999"}).body == b"ID_NOT_FOUND"
    assert api.call("POST", "/api/sysinfo_ver").body


def test_sysinfo_with_another_uuid_is_not_stored(api):
    assert api.call("POST", "/api/sysinfo", {**SYSINFO, "uuid": "b3RoZXI="}).body != b"SYSINFO_UPDATED"


def test_heartbeat(api):
    beat = {**DEVICE, "ver": 1005005, "modified_at": 0}
    assert api.call("POST", "/api/heartbeat", beat).status == 200
    assert api.call("POST", "/api/heartbeat", {**beat, "conns": [1, 2]}).status == 200


def test_audit_events_get_the_same_reply_and_can_be_repeated(api):
    event = {**DEVICE, "conn_id": 7, "session_id": 1, "nonce": "synthetic"}
    new = {**event, "action": "new", "ip": "198.51.100.7", "conn_audit_ref": "00000000-0000-4000-8000-000000000000"}
    for body in [new, new, {**event, "peer": ["2", "ada"], "type": 0}, {**event, "action": "close"}]:
        assert api.call("POST", "/api/audit/conn", body).body == b""
    source = {"id": "2", "ip": "198.51.100.7", "name": "ada"}
    file = {"conn_id": 7, "type": 0, "path": "/tmp/a", "is_file": True, "info": json.dumps({**source, "num": 1, "files": [["", 5]]})}
    alarm = {"conn_id": 7, "typ": 2, "info": json.dumps(source)}
    for kind, body in [("file", file), ("alarm", alarm)]:
        body = {**DEVICE, **body, "nonce": "00000000-0000-4000-8000-000000000001"}
        for _ in range(2):
            assert api.call("POST", f"/api/audit/{kind}", body).body == b""


# Enrollment and assignment with an API token

DEPLOY, ASSIGN = "/api/devices/deploy", "/api/devices/cli"
MACHINE = {"id": "enrolled-1", "uuid": "bWFjaGluZS0x", "pk": "A" * 43 + "="}


def deploy(api, token="synthetic-enroll-token", **changes):
    return api.call("POST", DEPLOY, {**MACHINE, **changes}, token)


def test_enrollment_can_be_repeated_but_an_id_has_one_machine(api):
    assert deploy(api).json == {"result": "OK"}
    assert deploy(api).json == {"result": "OK"}
    assert deploy(api, uuid="bWFjaGluZS0y").json == {"result": "ID_TAKEN"}
    assert deploy(api, id="").json == {"result": "INVALID_INPUT"}


def test_assignment_answers_like_the_client_expects(api):
    deploy(api)
    device = {"id": MACHINE["id"], "uuid": MACHINE["uuid"]}

    def assign(token="synthetic-assign-token", **fields):
        return api.call("POST", ASSIGN, {**device, **fields}, token).status

    assert [assign(user_name="mail"), assign(user_name="mail")] == [200, 200]
    assert api.call("POST", ASSIGN, {"id": MACHINE["id"], "user_name": "mail"}, "synthetic-assign-token").status == 200
    assert assign(address_book_name="Synthetic shared", address_book_alias="Enrolled") == 200
    assert assign(user_name="nobody") == assign(id="unknown", user_name="mail") == assign(address_book_name="None") == 404
    assert assign(uuid="b3RoZXI=", user_name="mail") == 409
    assert assign() == assign(user_name="mail", strategy_name="Strict") == 400


def test_api_tokens_work_only_in_their_scope_and_time(api):
    assert deploy(api, "synthetic-assign-token").status == 403
    assert api.call("POST", ASSIGN, {"id": MACHINE["id"], "user_name": "mail"}, "synthetic-enroll-token").status == 403
    for token in (None, "not-a-token", "synthetic-expired-token", api.token("alice")):
        assert deploy(api, token).status == 401
        assert api.call("POST", ASSIGN, {"id": MACHINE["id"], "user_name": "mail"}, token).status == 401
    assert api.call("GET", "/api/peers", token="synthetic-assign-token", query={"current": 1, "pageSize": 100}).status == 401


# Input handling

def test_malformed_json_is_an_error_and_not_a_crash(api):
    assert api.call("POST", "/api/login", "not an object", check=False).status == 401
    assert api.call("GET", "/api/login-options").status == 200


def test_unknown_route_is_404(api):
    assert api.call("GET", "/api/none", check=False).status == 404
