"""The live agent probe must not treat a failed Claude session as a pass."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

PROBE = Path(__file__).resolve().parents[1] / "agent_buttons_probe.py"

@unittest.skipIf(os.name == "nt", "fixture uses POSIX executable scripts")
class AgentButtonsProbe(unittest.TestCase):
    def run_probe(self, result, rc=0):
        with tempfile.TemporaryDirectory() as tmp:
            home = Path(tmp)
            cli = home / ".local" / "bin" / "claude"
            cli.parent.mkdir(parents=True)
            cli.write_text(f"#!/bin/sh\nprintf '%s\\n' '{result}'\nexit {rc}\n")
            cli.chmod(0o700)
            app = home / "vantage-app"
            app.write_text("#!/bin/sh\nprintf '%s\\n' '[]'\n")
            app.chmod(0o700)
            return subprocess.run(
                [sys.executable, str(PROBE), str(app), "go"],
                env={**os.environ, "HOME": tmp},
                text=True, capture_output=True, timeout=30,
            )

    def test_auth_failure_is_not_a_passing_session(self):
        run = self.run_probe(
            '{"type":"result","subtype":"success","is_error":true,"result":"Not logged in"}'
        )
        self.assertNotEqual(run.returncode, 0, run.stdout)
        self.assertIn("Not logged in", run.stdout)

    def test_nonzero_process_exit_is_not_a_passing_session(self):
        run = self.run_probe(
            '{"type":"result","subtype":"success","is_error":false,"result":"Done"}', rc=1
        )
        self.assertNotEqual(run.returncode, 0, run.stdout)

    def test_successful_session_still_passes(self):
        run = self.run_probe(
            '{"type":"result","subtype":"success","is_error":false,"result":"Done"}'
        )
        self.assertEqual(run.returncode, 0, run.stdout + run.stderr)
        self.assertIn("ALL BUTTON PROMPTS PASSED", run.stdout)
