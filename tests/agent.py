"""Exercise the installed protocol over pipes against the local Docker instance."""

import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
import uuid

BINARY = Path(__file__).resolve().parents[1] / "target" / "qtty"
URL = "postgres://postgres:qtty@127.0.0.1:54329/pagila"


class Agent(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        password = self.root / "pgpass"
        password.write_text("127.0.0.1:54329:pagila:postgres:qtty\n")
        password.chmod(0o600)
        profile = dict(id="locked", name="Docker", host="127.0.0.1", database="pagila",
                       port=54329, user="postgres", env="prod", options="-c app.role=agent")
        (self.root / "connections.json").write_text(json.dumps({"connections": [profile]}))
        self.env = dict(os.environ, QTTY_CONFIG_DIR=tmp.name, PGPASSFILE=str(password),
                        QTTY_NO_KEYCHAIN="1", PGPASSWORD="")
        self.client = subprocess.Popen([BINARY, "--headless"], env=self.env, text=True,
                                       stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        self.addCleanup(self.stop)

    def stop(self):
        self.client.stdin.close()
        self.client.wait(timeout=5)
        self.client.stdout.close()

    def send(self, op, ok=True, **args):
        self.client.stdin.write(json.dumps(dict(op=op, **args)) + "\n")
        self.client.stdin.flush()
        result = json.loads(self.client.stdout.readline())
        self.assertEqual(result["ok"], ok, result)
        return result

    def test_profile_lock_review_and_discard(self):
        failed = self.send("connect", target=URL + "?sslmode=require", ok=False)
        self.assertEqual(failed["code"], "tls")
        self.assertNotIn(URL, failed["error"])
        self.assertTrue(self.send("connect", target="locked")["locked"])
        self.send("open", table="actor")
        page = self.send("where", text="current_setting('app.role')='agent'", limit=1)
        self.assertEqual(page["data"]["rows"][0][1], "PENELOPE")
        self.assertEqual(self.send("delete", ok=False, row=0)["code"], "read_only")
        self.send("unlock", ok=False, text="wrong")
        self.send("unlock", text="pagila")
        self.send("edit", row=0, column="first_name", text="O'Connor")
        self.send("quit", ok=False)
        self.assertEqual(self.send("save", ok=False)["code"], "review_required")
        plan = self.send("review")["data"]
        self.assertEqual(plan[0]["args"][0], "O'Connor")
        self.send("edit", row=0, column="first_name", text="Another")
        self.assertEqual(self.send("save", ok=False)["code"], "review_required")
        self.assertEqual(self.send("discard")["pending"], 0)
        self.send("quit")
        self.assertEqual(self.client.wait(timeout=3), 0)

    def test_multi_page_navigation_and_recovery(self):
        self.send("connect", target=URL)
        self.send("open", table="public.rental")
        rows = self.send("rows")["data"]["rows"]
        self.assertEqual(len(rows), 200)
        self.assertEqual(self.send("next", limit=1)["data"]["rows"][0][0], "201")
        self.assertEqual(self.send("previous")["data"]["rows"], rows)
        failed = self.send("where", text="bad sql", ok=False)
        self.assertEqual((failed["code"], failed["sqlstate"]), ("sql", "42601"))
        self.assertEqual(self.send("rows")["data"]["rows"], rows)
        self.send("edit", column="customer_id", text="0", ok=False)
        self.send("edit", row=99999, column="customer_id", text="0", ok=False)
        self.send("open", table="actor_info")
        self.send("insert", ok=False)
        self.send("quit")

    def test_scripted_screen(self):
        script, tree = self.root / "keys.json", self.root / "tree.json"
        script.write_text(json.dumps([{"type": "key", "name": "Tab"},
                                      {"type": "text", "text": "jlK"}]))
        subprocess.run([BINARY, URL, "--script", script, "--tree", tree],
                       env=self.env, check=True, timeout=10)
        state = json.loads(tree.read_text())
        self.assertEqual(state["panel"], "Ficha de fila")
        self.assertIn("NICK", state["items"][1])

    def test_conflict_and_atomic_save_seen_from_another_connection(self):
        table = "public.qtty_test_" + uuid.uuid4().hex

        def sql(query):
            return subprocess.check_output(
                ["docker", "exec", "qtty-postgres-1", "psql", "-XAtq", "-v", "ON_ERROR_STOP=1",
                 "-U", "postgres", "-d", "pagila", "-c", query],
                env=self.env, text=True, timeout=10,
            ).strip()

        sql(f"CREATE TABLE {table} (id int PRIMARY KEY, label text NOT NULL)")
        self.addCleanup(sql, f"DROP TABLE {table}")
        sql(f"INSERT INTO {table} VALUES (1,'one'), (2,'two')")
        self.send("connect", target=URL)
        self.send("open", table=table)
        self.assertEqual(self.send("edit", row=1, column="label", text="two")["pending"], 0)
        self.send("delete", row=0)
        self.send("edit", row=1, column="label", text="D'Ávila")
        self.send("insert")
        self.send("edit", row=0, column="id", text="3")
        self.send("edit", row=0, column="label", text="three")
        self.send("review")
        sql(f"UPDATE {table} SET label='other' WHERE id=2")
        self.assertEqual(self.send("save", ok=False)["code"], "conflict")
        rows = f"SELECT * FROM {table} ORDER BY id"
        self.assertEqual(sql(rows), "1|one\n2|other")
        self.assertEqual(self.send("save", ok=False)["code"], "review_required")
        plan = self.send("review")["data"]
        self.assertTrue(plan[1]["conflict"])
        self.assertEqual(plan[1]["current"], ["2", "other"])
        self.assertEqual(self.send("save")["data"]["saved"], 3)
        self.assertEqual(sql(rows), "2|D'Ávila\n3|three")
        self.send("quit")


if __name__ == "__main__":
    unittest.main()
