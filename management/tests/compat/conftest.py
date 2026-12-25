"""HTTP-only fixtures. Set COMPAT_BASE_URL to test another server with the same seed data."""
import http.client
import json
import os
import subprocess
import sys
from pathlib import Path
from urllib.parse import urlencode, urlsplit

import pytest

from contract import Contract

HERE = Path(__file__).parent
SEED = json.loads((HERE.parents[1] / "contracts/fixtures/seed.json").read_text())
DEVICE = {"id": "100000001", "uuid": SEED["registered_devices"]["100000001"]}


class Reply:
    def __init__(self, status, content_type, body):
        self.status, self.content_type, self.body = status, content_type, body

    @property
    def json(self):
        return json.loads(self.body)


class Api:
    """Sends requests the way the client does and checks both directions against the contract."""

    def __init__(self, base_url, contract):
        self.host = urlsplit(base_url).netloc
        self.contract = contract
        self.requests = 0

    def call(self, method, path, body=None, token=None, query=None, content_type="application/json", check=True):
        data = b"" if body is None else json.dumps(body).encode()
        headers = {"Content-Type": content_type}
        if token is not None:
            headers["Authorization"] = f"Bearer {token}"
        if check:
            self.contract.check_request(method, path, data)
        connection = http.client.HTTPConnection(self.host, timeout=5)
        try:
            connection.request(method, path + (f"?{urlencode(query)}" if query else ""), data, headers)
            response = connection.getresponse()
            reply = Reply(response.status, response.getheader("Content-Type", ""), response.read())
        finally:
            connection.close()
        self.requests += 1
        if check:
            self.contract.check_response(method, path, reply.status, reply.content_type, reply.body)
        return reply

    def login(self, name, password=None):
        body = {"username": name, "password": password or SEED["users"][name]["password"], "autoLogin": True, "type": "account", **DEVICE}
        return self.call("POST", "/api/login", body, content_type="text/plain; charset=utf-8")

    def token(self, name):
        return self.login(name).json["access_token"]

    def pages(self, method, path, token, **extra):
        """The client's paging loop: total comes from the first page."""
        rows, current, total = [], 0, 0
        while True:
            current += 1
            page = self.call(method, path, token=token, query={"current": current, "pageSize": 100, **extra}).json
            total = total or page["total"]
            rows += page["data"]
            if current * 100 >= total:
                return rows, current


@pytest.fixture(scope="session")
def contract():
    return Contract()


def _simulator(*flags):
    process = subprocess.Popen(
        [sys.executable, str(HERE / "simulator.py"), "--port", "0", *flags], stdout=subprocess.PIPE, text=True
    )
    line = process.stdout.readline().strip()
    if not line:
        raise RuntimeError(f"simulator did not start, exit code {process.wait(5)}")
    return process, line


@pytest.fixture(scope="session")
def base_url():
    if url := os.environ.get("COMPAT_BASE_URL"):
        yield url
        return
    process, url = _simulator()
    yield url
    process.terminate()
    process.wait(5)


@pytest.fixture(scope="session")
def legacy_url():
    process, url = _simulator("--legacy")
    yield url
    process.terminate()
    process.wait(5)


@pytest.fixture
def api(base_url, contract):
    return Api(base_url, contract)


@pytest.fixture
def legacy(legacy_url, contract):
    return Api(legacy_url, contract)
