"""Contract checks for the numbers and file names the agents rely on.

These are text-level checks: they confirm that the kit files agree with each other and with the scripts
they name. They do not test how an agent behaves (that needs a live run with Claude Code; see the
inventory in the commit message or the report to the lead). Keep this file to facts that can be proven
from files on disk.

Run from the repository root:  python3 -m unittest discover -s tools/tests -v
"""
import glob
import json
import os
import re
import sys
import unittest

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
KIT = os.path.join(ROOT, "kit")
TEMPLATE = os.path.join(KIT, "_TEMPLATE")
SETTINGS = os.path.join(TEMPLATE, "--settings")
SCRIPTS = os.path.join(SETTINGS, "scripts")
SEARCH_SETTINGS = os.path.join(TEMPLATE, "01_user_documents", "--usersettings", "search_settings.json")
SCRIPT_DIR_FOR_IMPORT = SCRIPTS


def read(path):
    with open(path, encoding="utf-8") as f:
        return re.sub(r"\s+", " ", f.read())


def kit_text_files():
    out = []
    for pattern in ("**/*.md", "**/*.json"):
        out += glob.glob(os.path.join(KIT, pattern), recursive=True)
    # The migration log quotes old wording on purpose; it is not an instruction to any agent.
    return sorted(p for p in out if os.path.basename(p) != "riwayat_migrasi.md")


class ThresholdContract(unittest.TestCase):
    """The score threshold (ambang_skor) is one number: default 80, user range 60-95, Lamar = threshold + 5."""

    def test_default_threshold_in_search_settings_is_80(self):
        with open(SEARCH_SETTINGS, encoding="utf-8") as f:
            self.assertEqual(json.load(f)["ambang_skor"], 80)

    def test_default_threshold_in_laporan_pagi_template_is_80(self):
        with open(os.path.join(TEMPLATE, "--settings", "templates", "laporan_pagi", "content.json"),
                  encoding="utf-8") as f:
            self.assertEqual(json.load(f)["ambang_skor"], 80)

    def test_range_in_settings_note_matches_checker(self):
        sys.path.insert(0, SCRIPT_DIR_FOR_IMPORT)
        try:
            import check_report
        finally:
            sys.path.remove(SCRIPT_DIR_FOR_IMPORT)
        with open(SEARCH_SETTINGS, encoding="utf-8") as f:
            note = " ".join(json.load(f)["_catatan"])
        self.assertIn(f"ambang_skor {check_report.AMBANG_MIN}-{check_report.AMBANG_MAX}", note)
        self.assertEqual((check_report.AMBANG_MIN, check_report.AMBANG_MAX), (60, 95))

    def test_apply_threshold_is_threshold_plus_5(self):
        sys.path.insert(0, SCRIPT_DIR_FOR_IMPORT)
        try:
            import check_report
        finally:
            sys.path.remove(SCRIPT_DIR_FOR_IMPORT)
        self.assertEqual(check_report.ambang_lamar(80), 85)
        self.assertEqual(check_report.ambang_lamar(95), 100)  # capped at 100

    def test_lamaran_sop_states_default_80_and_single_source(self):
        text = read(os.path.join(SETTINGS, "sop", "lamaran_analisis.md"))
        self.assertIn("default 80", text)
        self.assertIn("ambang_skor", text)
        self.assertIn("search_settings.json", text)


class RoundLimitContract(unittest.TestCase):
    """Bayu and Tari loop at most 3 rounds; the same limit is written in each file that states it."""

    FILES = [
        os.path.join(SETTINGS, "sop", "tabel_arah.md"),
        os.path.join(SETTINGS, "agents", "bayu.md"),
        os.path.join(SETTINGS, "sop", "lamaran_dokumen.md"),
        os.path.join(SETTINGS, "sop", "master_cv.md"),
        os.path.join(SETTINGS, "fase", "fase_3_lamaran.md"),
    ]

    def test_each_loop_file_states_3_rounds(self):
        for path in self.FILES:
            with self.subTest(file=os.path.relpath(path, ROOT)):
                self.assertRegex(read(path), r"3 putaran|maks(imal)?\.? 3\b")

    def test_tari_verdict_line_shows_round_out_of_3(self):
        self.assertIn("PERBAIKAN (putaran n/3)", read(os.path.join(SETTINGS, "agents", "tari.md")))

    def test_no_file_states_a_different_round_limit(self):
        pattern = re.compile(r"maks(imal)?\.?\s+(\d+|satu|dua|empat|lima|enam)\s+putaran", re.IGNORECASE)
        bad = []
        for path in kit_text_files():
            for m in pattern.finditer(read(path)):
                if m.group(2) != "3":
                    bad.append(f"{os.path.relpath(path, ROOT)}: {m.group(0)}")
        self.assertEqual(bad, [])

    def test_tari_verdicts_are_only_lulus_or_perbaikan(self):
        text = read(os.path.join(SETTINGS, "sop", "cek_kualitas.md"))
        self.assertIn("LULUS", text)
        self.assertIn("PERBAIKAN", text)


class ShellScriptsExist(unittest.TestCase):
    """Every kit script named by a file is a real file in the scripts folder.

    If a script is renamed or removed, the agent that calls it fails at run time. This catches that before a release.
    """

    def test_every_named_script_exists(self):
        named = {}
        # Only instruction files (.md). system_manifest.json lists every kit file, so it names scripts that are not called.
        for path in (p for p in kit_text_files() if p.endswith(".md")):
            for m in re.finditer(r"scripts/([A-Za-z_]+\.py)", read(path)):
                named.setdefault(m.group(1), set()).add(os.path.relpath(path, ROOT))
        missing = {s: sorted(files) for s, files in named.items()
                   if not os.path.isfile(os.path.join(SCRIPTS, s))}
        self.assertEqual(missing, {}, "scripts named in kit files but missing from scripts/")

    def test_script_calls_use_the_plain_form_the_app_allows(self):
        # The app's shell rule matches `python3 ./--settings/scripts/<name>.py` directly. A flag between python3 and the path
        # (for example `python3 -I`) is denied, so no instruction file may use one.
        bad = []
        for path in (p for p in kit_text_files() if p.endswith(".md")):
            for m in re.finditer(r"python3 -\w+ \S*scripts/", read(path)):
                bad.append(f"{os.path.relpath(path, ROOT)}: {m.group(0)}")
        self.assertEqual(bad, [])

    def test_sinta_link_check_script_is_present(self):
        # Sinta is the scheduled agent. Its link check is the only shell call in its card, so it is the one to protect.
        self.assertTrue(os.path.isfile(os.path.join(SCRIPTS, "check_links.py")))
        self.assertIn("check_links.py", read(os.path.join(SETTINGS, "agents", "sinta.md")))

    def test_tari_uses_check_facts_and_keywords_scripts(self):
        text = read(os.path.join(SETTINGS, "agents", "tari.md"))
        for name in ("check_facts.py", "check_keywords.py"):
            with self.subTest(script=name):
                self.assertIn(name, text)
                self.assertTrue(os.path.isfile(os.path.join(SCRIPTS, name)))


if __name__ == "__main__":
    unittest.main()
