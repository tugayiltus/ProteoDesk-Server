"""Validate HTTP messages against management/contracts/client-api.yaml."""
import json
import re
from pathlib import Path

import yaml
from jsonschema import Draft202012Validator
from referencing import Registry, Resource
from referencing.jsonschema import DRAFT202012

CONTRACT_PATH = Path(__file__).parents[2] / "contracts" / "client-api.yaml"
URN = "urn:client-api"


class Contract:
    def __init__(self) -> None:
        self.doc = yaml.safe_load(CONTRACT_PATH.read_text())
        self.registry = Registry().with_resource(URN, Resource(self.doc, DRAFT202012))

    def operations(self):
        for path, item in self.doc["paths"].items():
            for method, operation in item.items():
                yield path, method, operation

    def operation(self, method: str, path: str) -> dict:
        found = [
            (template.count("{"), operation)
            for template, verb, operation in self.operations()
            if verb == method.lower() and re.fullmatch(re.sub(r"\{\w+\}", "[^/]+", template), path)
        ]
        if not found:
            raise AssertionError(f"{method} {path} is not in the contract")
        return min(found, key=lambda pair: pair[0])[1]

    def _resolve(self, node: dict) -> dict:
        while "$ref" in node:
            target = self.doc
            for part in node["$ref"].removeprefix("#/").split("/"):
                target = target[part]
            node = target
        return node

    def _validate(self, schema: dict, value) -> None:
        # Absolute references let the registry resolve "#/components/..." inside a detached schema.
        absolute = json.loads(json.dumps(schema).replace('"#/', f'"{URN}#/'))
        Draft202012Validator(absolute, registry=self.registry).validate(value)

    def check_request(self, method: str, path: str, body: bytes) -> None:
        declared = self.operation(method, path).get("requestBody")
        if declared is None:
            assert body == b"", f"{path} is declared without a request body"
            return
        media = next(iter(self._resolve(declared)["content"].values()))
        self._validate(media["schema"], json.loads(body))

    def check_response(self, method: str, path: str, status: int, content_type: str, body: bytes) -> None:
        responses = self.operation(method, path)["responses"]
        assert str(status) in responses, f"{method} {path} returned undocumented status {status}"
        content = self._resolve(responses[str(status)]).get("content")
        if content is None:
            if status == 200:
                assert body == b"", f"{method} {path} must return an empty body"
            return
        media_type = content_type.split(";")[0]
        assert media_type in content, f"{method} {path} returned {media_type}"
        value = body.decode() if media_type == "text/plain" else json.loads(body)
        self._validate(content[media_type]["schema"], value)
