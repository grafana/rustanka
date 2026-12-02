#!/usr/bin/env python3
"""Regenerate the embedded patch metadata from the pinned Kubernetes OpenAPI spec."""

import json
from pathlib import Path
from urllib.request import urlopen

KUBERNETES_VERSION = "v1.36.0"
SOURCE = (
    f"https://raw.githubusercontent.com/kubernetes/kubernetes/{KUBERNETES_VERSION}"
    "/api/openapi-spec/swagger.json"
)
METADATA = (
    "$ref",
    "x-kubernetes-group-version-kind",
    "x-kubernetes-patch-strategy",
    "x-kubernetes-patch-merge-key",
    "x-kubernetes-list-type",
    "x-kubernetes-list-map-keys",
)


def patch_schema(schema):
    result = {key: schema[key] for key in METADATA if key in schema}
    properties = {
        name: patch_schema(field) for name, field in schema.get("properties", {}).items()
    }
    if properties:
        result["properties"] = properties
    for key in ("items", "additionalProperties"):
        if isinstance(schema.get(key), dict):
            result[key] = patch_schema(schema[key])
    if "allOf" in schema:
        result["allOf"] = [patch_schema(part) for part in schema["allOf"]]
    return result


def main():
    with urlopen(SOURCE, timeout=30) as response:
        definitions = json.load(response)["definitions"]
    with Path(__file__).with_name("builtin.json").open("w", encoding="utf-8") as output:
        output.write("{\n")
        lines = (
            f"  {json.dumps(name)}: {json.dumps(patch_schema(schema), sort_keys=True, separators=(',', ':'))}"
            for name, schema in sorted(definitions.items())
        )
        output.write(",\n".join(lines))
        output.write("\n}\n")


if __name__ == "__main__":
    main()
