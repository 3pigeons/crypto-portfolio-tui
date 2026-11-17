"""Offline checks for coverage claims; these tests make no provider calls."""
from base64 import urlsafe_b64encode
from copy import deepcopy
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import tomllib
import unittest

from sample_coverage import ROOT, assess, assignment_checks, corpus, dumps


def write_fixture_corpus(directory):
    thru_key = bytes([42] * 32)
    wallets = {
        "arbitrum": "0x" + "11" * 20,
        "avalanche": "0x" + "22" * 20,
        "solana": "11111111111111111111111111111112",
        "thru": "ta" + urlsafe_b64encode(thru_key + bytes([sum(thru_key) % 256])).decode(),
    }
    gmx_profiles = [
        {"file": f"{kind.lower()}.toml", "requirements": [
            {"family": f"GMX {kind}", "source": "GMX v2", "account": f"fixture-{kind}"}
        ]}
        for kind in ("GM", "GLV")
    ]
    profiles = {
        "arbitrum": gmx_profiles,
        "avalanche": gmx_profiles,
        "solana": [
            {"file": "receipt.toml", "families": ["NAV receipt"],
             "expected_sources": {"Wallet": 1}, "expected_mints": ["fixture-receipt-mint"],
             "expected_accounts": ["fixture-receipt-account"]},
            {"file": "raydium-clmm.toml", "families": ["Raydium CLMM", "Kamino farm custody"],
             "expected_sources": {"Raydium CLMM": 1}, "expected_claims": {"Kamino Liquidity": 1},
             "expected_accounts": ["fixture-lp", "fixture-farm"]},
        ],
        "thru": [
            {"file": "amm.toml", "requirements": [
                {"family": "Thru native balance", "source": "Wallet", "id_contains": "native"},
                {"family": "Thru wallet tokens", "source": "Wallet", "id_contains": "fixture-token"},
                {"family": "Thru AMM", "source": "Thru AMM", "id_contains": "fixture-pool",
                 "account": "fixture-lp-account"},
            ]}
        ],
    }
    for chain, chain_profiles in profiles.items():
        path = directory / chain
        path.mkdir(parents=True)
        manifest = {"profiles": chain_profiles}
        if chain == "thru":
            manifest["gaps"] = [{"family": "Thru CLOB"}]
        (path / "manifest.json").write_text(json.dumps(manifest))
        config = {"wallets": [{"label": f"Fixture {chain}", "address": wallets[chain], "chains": [chain]}]}
        for profile in chain_profiles:
            (path / profile["file"]).write_text(dumps(config))


class SampleCoverageTests(unittest.TestCase):
    def setUp(self):
        self.directory = Path(self.enterContext(tempfile.TemporaryDirectory()))
        write_fixture_corpus(self.directory)
        self.combined, self.cases, self.gaps = corpus(self.directory)

    def test_combined_fixture_config_round_trips(self):
        config = tomllib.loads(dumps(self.combined))
        self.assertEqual(config, self.combined)
        self.assertEqual(len(config["wallets"]), 4)
        self.assertTrue(all(row["assigned"] for row in assignment_checks(config, self.cases)))
        for chain in ("arbitrum", "avalanche"):
            self.assertTrue(config["chains"][chain]["protocols"]["gmx"])

    def test_merge_rejects_missing_corpus(self):
        with self.assertRaisesRegex(ValueError, "No benchmark manifests"):
            corpus(self.directory / "missing")

    def test_generated_fixture_config_passes_release_cli(self):
        binary = os.environ.get("PORTFOLIO_TEST_BINARY")
        if not binary:
            self.skipTest("PORTFOLIO_TEST_BINARY selects the built CLI")
        output = self.directory / "combined.toml"
        run = subprocess.run(
            [sys.executable, str(ROOT / "scripts/sample_coverage.py"), "--corpus", str(self.directory),
             "--build", str(output), "--binary", binary],
            capture_output=True, text=True, check=False,
        )
        self.assertEqual(run.returncode, 0, run.stderr)
        self.assertEqual(tomllib.loads(output.read_text()), self.combined)

    def test_gmx_requires_both_receipts_on_both_chains(self):
        for chain in ("arbitrum", "avalanche"):
            gm = next(c for c in self.cases if c["chain"] == chain and c["families"] == ["GMX GM"])
            glv = next(c for c in self.cases if c["chain"] == chain and c["families"] == ["GMX GLV"])
            source = {"chain": chain, "wallet": gm["owner"], "source": "GMX v2",
                      "positions": [{"id": "gm", "name": "GM", "amount": "1",
                                     "accounts": [gm["requirements"][0]["account"]]}]}
            data = {"sources": {"gm": source}}
            self.assertTrue(assess(data, gm))
            self.assertFalse(assess(data, glv))
            source["positions"][0]["amount"] = "0"
            self.assertFalse(assess(data, gm))
            source["positions"][0].update(amount="1", ignored=True)
            self.assertFalse(assess(data, gm))

    def test_missing_configured_chain_is_not_covered(self):
        config = deepcopy(self.combined)
        config["wallets"] = [w for w in config["wallets"] if "avalanche" not in w["chains"]]
        checks = assignment_checks(config, self.cases)
        self.assertTrue(any(not row["assigned"] for row in checks
                            if row["chain"] == "avalanche" and row["families"] == ["GMX GM"]))

    def test_gas_balance_cannot_stand_in_for_solana_receipt(self):
        case = next(c for c in self.cases if c["chain"] == "solana" and c["expected_mints"])
        position = {"id": "wallet", "name": "SOL", "amount": "1", "mint": "unrelated",
                    "accounts": case["expected_accounts"]}
        data = {"sources": {"wallet": {"chain": "solana", "wallet": case["owner"],
                                       "source": "Wallet", "positions": [position]}}}
        self.assertFalse(assess(data, case))
        position["mint"] = case["expected_mints"][0]
        self.assertTrue(assess(data, case))
        position["accounts"] = []
        self.assertFalse(assess(data, case))

    def test_thru_wallet_tokens_cannot_stand_in_for_an_amm_receipt(self):
        case = next(case for case in self.cases if case["chain"] == "thru")
        self.assertEqual({gap["family"] for gap in self.gaps if gap["chain"] == "thru"},
                         {"Thru CLOB"})
        native, token, amm = case["requirements"]
        wallet = {"chain": "thru", "wallet": case["owner"], "source": "Wallet",
                  "positions": [
                      {"id": native["id_contains"], "name": "THRU", "amount": "1"},
                      {"id": token["id_contains"], "name": "ZERO", "amount": "1"},
                  ]}
        data = {"sources": {"wallet": wallet}}
        self.assertFalse(assess(data, case))
        data["sources"]["amm"] = {
            "chain": "thru", "wallet": case["owner"], "source": "Thru AMM",
            "positions": [{"id": amm["id_contains"], "name": "AMM LP shares",
                           "accounts": [amm["account"]], "amount": "1"}],
        }
        self.assertTrue(assess(data, case))

    def test_solana_expected_claim_can_have_an_unknown_quantity(self):
        case = next(case for case in self.cases if case["file"] == "raydium-clmm.toml")
        clmm_account, farm_account = case["expected_accounts"]
        data = {"sources": {
            name: {"chain": "solana", "wallet": case["owner"], "source": name,
                   "positions": [position]}
            for name, position in [
                ("Raydium CLMM", {"id": "lp", "name": "LP", "amount": "1",
                                 "accounts": [clmm_account]}),
                ("Kamino Liquidity", {"id": "farm", "name": "Farm shares",
                                      "amount": None, "valuation_error": "Unknown share conversion",
                                      "accounts": [farm_account]}),
            ]
        }}
        self.assertTrue(assess(data, case))
        data["sources"]["Kamino Liquidity"]["positions"][0]["ignored"] = True
        self.assertFalse(assess(data, case))


if __name__ == "__main__":
    unittest.main()
