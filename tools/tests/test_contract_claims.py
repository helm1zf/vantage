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
import shutil
import subprocess
import sys
import tempfile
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


def kit_text_files(include_migration_log=False):
    out = []
    for pattern in ("**/*.md", "**/*.json"):
        out += glob.glob(os.path.join(KIT, pattern), recursive=True)
    # The migration log quotes old script names (history, not in scripts/). Names are checked without it; calls
    # are checked with it, because sop/update.md tells the agent to carry out its migration blocks.
    if include_migration_log:
        return sorted(out)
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


class ScriptInventory(unittest.TestCase):
    """script_inventory.json is the one list of kit scripts the SOPs call (and the app calls). These checks keep it true."""

    INV = os.path.join(SCRIPTS, "script_inventory.json")
    @classmethod
    def setUpClass(cls):
        with open(cls.INV, encoding="utf-8") as f:
            cls.inv = json.load(f)
        cls.entries = {e["nama"]: e for e in cls.inv["skrip"]}

    def test_classes_and_fields_are_known(self):
        for e in self.inv["skrip"]:
            with self.subTest(skrip=e["nama"]):
                self.assertIn(e["kelas"], {"chat", "dev", "lib"})
                self.assertIsInstance(e["bentuk"], list)
                self.assertIsInstance(e["sop"], list)
                self.assertIsInstance(e["dipanggil_app"], bool)

    def test_every_script_named_in_an_sop_is_in_the_inventory(self):
        named = set()
        for path in (p for p in kit_text_files() if p.endswith(".md")):
            named.update(re.findall(r"\b([A-Za-z_][A-Za-z0-9_]*\.py)\b", read(path)))
        missing = sorted(named - set(self.entries))
        self.assertEqual(missing, [], "named in kit .md but not in script_inventory.json")

    def test_every_inventory_script_exists_where_it_says(self):
        for e in self.inv["skrip"]:
            with self.subTest(skrip=e["nama"]):
                self.assertTrue(os.path.isfile(os.path.join(TEMPLATE, e["lokasi"], e["nama"])),
                                f"{e['nama']} not at {e['lokasi']}")

    def test_every_sop_path_in_the_inventory_exists(self):
        for e in self.inv["skrip"]:
            for sop in e["sop"]:
                with self.subTest(skrip=e["nama"], sop=sop):
                    self.assertTrue(os.path.isfile(os.path.normpath(os.path.join(SETTINGS, sop))), sop)

    def test_chat_calls_use_the_form_the_app_rule_allows(self):
        for e in self.inv["skrip"]:
            if e["kelas"] != "chat":
                continue
            for call in e["bentuk"]:
                with self.subTest(skrip=e["nama"], call=call):
                    self.assertTrue(call.startswith(f"python3 ./{e['lokasi']}/{e['nama']}"), call)


class RefusalFallbacks(unittest.TestCase):
    """When the app refuses a script (or it fails), every SOP writes the same outcome: no unverified result, no PERBAIKAN-as-LULUS, no PDF, no sent report."""

    TABLE = os.path.join(SETTINGS, "sop", "tabel_arah.md")

    def test_one_table_defines_the_refusal_outcomes(self):
        text = read(self.TABLE)
        self.assertIn("## Kalau skrip ditolak", text)
        for name in ("check_links.py", "check_facts.py", "check_keywords.py", "export_pdf.py",
                     "check_report.py", "build_laporan_pagi.py"):
            with self.subTest(skrip=name):
                self.assertIn(f"`{name}`", text)
        self.assertIn("`UNVERIFIED`", text)
        self.assertIn("`PERBAIKAN (putaran n/3)`", text)

    def test_the_table_only_names_scripts_in_the_inventory(self):
        with open(os.path.join(SCRIPTS, "script_inventory.json"), encoding="utf-8") as f:
            inv = {e["nama"] for e in json.load(f)["skrip"]}
        named = set(re.findall(r"`([a-z_]+\.py)`", read(self.TABLE)))
        self.assertTrue(named <= inv, sorted(named - inv))

    def test_each_agent_card_points_to_its_outcome(self):
        cases = {
            os.path.join(SETTINGS, "agents", "sinta.md"): ("`check_links.py` ditolak", "UNVERIFIED"),
            os.path.join(SETTINGS, "agents", "tari.md"): ("`check_facts.py` atau `check_keywords.py` ditolak", "bukan `LULUS`"),
            os.path.join(SETTINGS, "agents", "bayu.md"): ("`export_pdf.py` ditolak", "tidak ada PDF"),
            os.path.join(SETTINGS, "sop", "laporan_pagi.md"): ("Skrip yang ditolak", "tidak dikirim"),
        }
        for path, (phrase, outcome) in cases.items():
            with self.subTest(file=os.path.basename(path)):
                text = read(path)
                self.assertIn(phrase, text)
                self.assertIn(outcome, text)
                self.assertIn("tabel_arah.md", text)


class ChatScriptsImportIsolated(unittest.TestCase):
    """Chat scripts must find their own sibling modules under `python -I` (isolated mode leaves the script folder off
    sys.path, and the app may run them that way). Missing third-party packages (docx, openpyxl) are an install question
    and are not checked here."""

    def test_chat_scripts_find_their_sibling_modules_under_isolated_mode(self):
        with open(ScriptInventory.INV, encoding="utf-8") as f:
            chat = [e for e in json.load(f)["skrip"] if e["kelas"] == "chat"]
        own = {os.path.splitext(os.path.basename(p))[0] for p in glob.glob(os.path.join(SCRIPTS, "*.py"))}
        own.add("build_tracker")
        with tempfile.TemporaryDirectory() as tmp:
            user = os.path.join(tmp, "dummy_user")  # the sample user: a copy of the template
            shutil.copytree(TEMPLATE, user)
            for e in chat:
                r = subprocess.run([sys.executable, "-I", f"./{e['lokasi']}/{e['nama']}", "--help"], cwd=user,
                                   capture_output=True, text=True, stdin=subprocess.DEVNULL, timeout=120)
                for m in re.finditer(r"No module named '(\w+)'", r.stderr):
                    with self.subTest(script=e["nama"]):
                        self.assertNotIn(m.group(1), own,
                                         f"{e['nama']} cannot import its own module {m.group(1)} under python -I")


class PythonCallsMatchInventory(unittest.TestCase):
    """Every python call in kit markdown is one the app's shell rule accepts (script_inventory.json: ./<lokasi>/<nama>, no
    flag before the path), or one of the known refusals below. The test fails on any new call that is neither."""

    CALL = re.compile(r"\bpython3?\s+((?:-\w\s+)*)(\S+)")
    # Known calls the app refuses by design. Each one needs an owner decision; the test also fails when one disappears.
    # Empty: no SOP calls a dev script any more. Add an entry only with an owner decision.
    KNOWN_REFUSED = {}

    @classmethod
    def setUpClass(cls):
        with open(ScriptInventory.INV, encoding="utf-8") as f:
            inv = json.load(f)
        cls.accepted = {"./" + e["lokasi"] + "/" + e["nama"] for e in inv["skrip"] if e["kelas"] == "chat"}
        cls.module_calls = {" ".join(c["bentuk"].split()[:3]) for c in inv["perintah_lain"]}

    def calls(self):
        for path in (p for p in kit_text_files(include_migration_log=True) if p.endswith(".md")):
            with open(path, encoding="utf-8") as f:
                for n, line in enumerate(f.read().splitlines(), 1):
                    for m in self.CALL.finditer(line):
                        token = re.sub(r"[`\"'.,;:)]+$", "", m.group(2).strip("`\"'"))
                        yield f"{os.path.relpath(path, ROOT)}:{n}", m.group(0), m.group(1).strip(), token

    def test_every_python_call_is_accepted_or_a_known_refusal(self):
        bad, refused = [], set()
        for where, text, flags, token in self.calls():
            if flags == "-m":
                if " ".join(text.split()[:3]) not in self.module_calls:
                    bad.append(f"{where}: {text} is not listed in perintah_lain")
            elif token.endswith(".py"):
                if flags:
                    bad.append(f"{where}: flag before the script path: {text}")
                elif token in self.accepted:
                    pass
                elif token in self.KNOWN_REFUSED:
                    refused.add(token)
                else:
                    bad.append(f"{where}: {text} is not an accepted form")
            # anything else is prose ("python dari ..."), not a call
        self.assertEqual(bad, [])
        self.assertEqual(set(self.KNOWN_REFUSED) - refused, set(), "known refusal no longer in the kit: remove it")

    def test_the_inventory_has_a_form_for_build_tracker_and_account_import(self):
        self.assertIn("./02_workflow/03_Tracker/build_tracker.py", self.accepted)
        self.assertIn("./--settings/scripts/account_import.py", self.accepted)


if __name__ == "__main__":
    unittest.main()
