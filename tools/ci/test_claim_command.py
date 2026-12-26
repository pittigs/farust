#!/usr/bin/env python3
"""Tests for the rules in claim_command.py (no network): `python3 tools/ci/test_claim_command.py`."""

import datetime as dt
import unittest

import claim_command as cc

NOW = dt.datetime(2026, 12, 24, 12, 0, tzinfo=dt.timezone.utc)


def issue(**over):
    base = {
        "state": "open",
        "labels": [],
        "assignees": [],
        "user": {"login": "filer", "type": "User"},
        "created_at": "2026-12-20T12:00:00Z",
    }
    base.update(over)
    return base


class ParseCommand(unittest.TestCase):
    def test_plain_and_agent_forms(self):
        self.assertEqual(cc.parse_command("/claim"), "/claim")
        self.assertEqual(cc.parse_command("  /unclaim  \nthanks"), "/unclaim")
        self.assertEqual(cc.parse_command("\U0001f916 Agent: /claim"), "/claim")

    def test_other_text_is_not_a_command(self):
        for body in ["", "please /claim", "/claim this for me", "/claimed", "> /claim"]:
            self.assertIsNone(cc.parse_command(body), body)


class ClaimRefusal(unittest.TestCase):
    def test_free_issue_can_be_claimed(self):
        self.assertIsNone(cc.claim_refusal(issue(), "ann", 0, NOW))

    def test_taken_closed_and_pull_request(self):
        self.assertIn("taken by `bob`", cc.claim_refusal(issue(assignees=[{"login": "bob"}]), "ann", 0, NOW))
        self.assertIn("already hold", cc.claim_refusal(issue(assignees=[{"login": "ann"}]), "ann", 0, NOW))
        self.assertIn("closed", cc.claim_refusal(issue(state="closed"), "ann", 0, NOW))
        self.assertIn("pull request", cc.claim_refusal(issue(pull_request={"url": "x"}), "ann", 0, NOW))

    def test_tracker_labels_block(self):
        for name in ["tracker", "Proposal", "not claimable"]:
            self.assertIn("not claimed as a whole", cc.claim_refusal(issue(labels=[{"name": name}]), "ann", 0, NOW))

    def test_first_hour_belongs_to_the_filer(self):
        fresh = issue(created_at="2026-12-24T11:30:00Z")
        self.assertIn("first hour", cc.claim_refusal(fresh, "ann", 0, NOW))
        self.assertIsNone(cc.claim_refusal(fresh, "filer", 0, NOW))
        bot = issue(created_at="2026-12-24T11:30:00Z", user={"login": "b[bot]", "type": "Bot"})
        self.assertIsNone(cc.claim_refusal(bot, "ann", 0, NOW))

    def test_limit(self):
        self.assertIsNone(cc.claim_refusal(issue(), "ann", cc.MAX_CLAIMS - 1, NOW))
        self.assertIn("limit", cc.claim_refusal(issue(), "ann", cc.MAX_CLAIMS, NOW))


class Stale(unittest.TestCase):
    def test_only_old_claims_without_a_pull_request(self):
        old = NOW - dt.timedelta(days=cc.STALE_DAYS, hours=1)
        young = NOW - dt.timedelta(days=cc.STALE_DAYS - 1)
        self.assertTrue(cc.is_stale(old, NOW, False))
        self.assertFalse(cc.is_stale(old, NOW, True))
        self.assertFalse(cc.is_stale(young, NOW, False))


if __name__ == "__main__":
    unittest.main()
