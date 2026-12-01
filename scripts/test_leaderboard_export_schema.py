"""Verify the machine-readable contract against the CLI's export golden."""

import copy
import json
import unittest
from pathlib import Path

from jsonschema import Draft202012Validator

ROOT = Path(__file__).resolve().parents[1]
SCHEMA = ROOT / "crates/sharpebench-core/schema/leaderboard-export.schema.json"
GOLDEN = (
    ROOT
    / "crates/sharpebench-cli/tests/fixtures/leaderboard-arena/leaderboard.json"
)


class LeaderboardExportSchema(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        schema = json.loads(SCHEMA.read_text(encoding="utf-8"))
        Draft202012Validator.check_schema(schema)
        cls.validator = Draft202012Validator(schema)
        cls.fixture = json.loads(GOLDEN.read_text(encoding="utf-8"))

    def test_scored_and_refused_rows_in_cli_export_golden_validate(self):
        self.assertIn("refused", [row["headline"]["verdict"] for row in self.fixture["rows"]])
        self.validator.validate(self.fixture)

    def test_wrong_version_and_unknown_fields_are_refused(self):
        record = copy.deepcopy(self.fixture)
        record["schema"] = "sharpebench.leaderboard-export.v2"
        self.assertFalse(self.validator.is_valid(record))
        record = copy.deepcopy(self.fixture)
        record["rows"][0]["unknown"] = True
        self.assertFalse(self.validator.is_valid(record))

    def test_required_nullable_field_and_two_element_interval(self):
        record = copy.deepcopy(self.fixture)
        del record["rows"][0]["dsr"]
        self.assertFalse(self.validator.is_valid(record))
        record = copy.deepcopy(self.fixture)
        record["rows"][0]["dsr_interval"] = [0.87]
        self.assertFalse(self.validator.is_valid(record))

    def test_evidence_branch_requires_its_specific_members(self):
        record = copy.deepcopy(self.fixture)
        qualifiers = record["rows"][0]["headline"]["qualifiers"]
        qualifiers["evidence"] = {"status": "noncertifying", "mode": "forward"}
        self.assertFalse(self.validator.is_valid(record))


if __name__ == "__main__":
    unittest.main()
