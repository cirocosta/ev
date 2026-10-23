# /// script
# dependencies = ["openapi-spec-validator==0.9.0", "jsonschema==4.26.0"]
# ///

"""Validate the generated OpenAPI document and representative wire fixtures."""

import json
from pathlib import Path

from jsonschema import Draft202012Validator, FormatChecker
from openapi_spec_validator import validate


def main():
    api_dir = Path(__file__).resolve().parent
    document = json.loads((api_dir / "openapi.yaml").read_text())
    validate(document)
    fixtures = json.loads((api_dir / "testdata" / "fixtures.json").read_text())
    for fixture in fixtures:
        root = {
            "$ref": fixture["schema"],
            "components": document["components"],
            "paths": document["paths"],
        }
        validator = Draft202012Validator(root, format_checker=FormatChecker())
        errors = list(validator.iter_errors(fixture["value"]))
        if bool(errors) == fixture["valid"]:
            detail = "; ".join(error.message for error in errors)
            raise SystemExit(
                f"{fixture['name']}: unexpected validation result: {detail}"
            )
    print(f"OpenAPI 3.1 document and {len(fixtures)} wire fixtures: ok")


if __name__ == "__main__":
    main()
