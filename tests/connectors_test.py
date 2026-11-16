"""CI integration fixtures: no user chat files, process scans or network access."""
import json
from contextlib import closing
import os
from pathlib import Path
import sqlite3
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
CONNECTORS = ROOT / "dist" / "connectors"
PINS = json.loads((ROOT / "config" / "connectors.lock.json").read_text())


class ConnectorSetupTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="calendar-connector-ci-", dir=ROOT / "target")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.profile = self.root / "profile"
        self.profile.mkdir()

    def invoke(self, provider, args, account="123456789", scoped=False):
        env = dict(os.environ, CALENDAR_CONNECTOR_HOME=str(self.profile), CALENDAR_ACCOUNT=account)
        env.pop("WX_DAEMON_MODE", None)
        env.pop("CALENDAR_GROUP_ID", None)
        if scoped:
            env["CALENDAR_GROUP_ID"] = "999" if provider == "qq" else "fixture@chatroom"
        return subprocess.run([str(CONNECTORS / PINS[provider]["binary"]), *args],
                              cwd=self.profile, env=env, capture_output=True, timeout=15)

    def test_contract_and_scope_gates(self):
        for provider in PINS:
            result = self.invoke(provider, ["--calendar-contract"])
            self.assertEqual(result.returncode, 0)
            contract = json.loads(result.stdout)
            self.assertEqual(contract["provider"], provider)
            self.assertEqual(contract["revision"], PINS[provider]["revision"])
            self.assertTrue(contract["scoped"])
            for args in (["search", "anything"], ["history", "wrong"], ["sessions"]):
                denied = self.invoke(provider, args, scoped=True)
                self.assertEqual(denied.returncode, 4)

    def test_qq_initializes_custom_account_database_in_isolated_profile(self):
        account = "123456789"
        database = self.root / account / "nt_qq" / "nt_db" / "nt_msg.db"
        database.parent.mkdir(parents=True)
        with closing(sqlite3.connect(database)) as connection:
            connection.execute("CREATE TABLE c2c_msg_table (id INTEGER)")
        (self.profile / "config.toml").write_text(f"db_path = {json.dumps(str(database))}\n", encoding="utf8")
        result = self.invoke("qq", ["init", "--account", account, "--consent-decrypt", "--json"])
        self.assertEqual(result.returncode, 0, result.stderr.decode("utf8", errors="replace"))
        report = json.loads(result.stdout)
        self.assertEqual(report["status"], "ready")
        self.assertEqual(report["account"], account)
        # A different account cannot accept the previously configured cache.
        mismatch = self.invoke("qq", ["init", "--account", "987654321", "--json"], account="987654321")
        self.assertNotEqual(mismatch.returncode, 0)
        self.assertNotEqual(json.loads(mismatch.stdout)["status"], "ready")

    def test_qq_strips_disguised_header_before_looking_for_sqlcipher(self):
        account = "123456789"
        database = self.root / account / "nt_qq" / "nt_db" / "nt_msg.db"
        database.parent.mkdir(parents=True)
        payload = b"SQLite header 3\x00" + (b"\x11" * (1024 - 16)) + b"cipher-pages"
        database.write_bytes(payload)
        sqlcipher = self.root / "sqlcipher.exe"
        sqlcipher.write_bytes(b"")
        (self.profile / "config.toml").write_text(
            "db_path = " + json.dumps(str(database)) + "\n"
            + 'db_uin = "' + account + '"\n'
            + "sqlcipher_bin = " + json.dumps(str(sqlcipher)) + "\n",
            encoding="utf8",
        )
        key = "0123456789abcdef"
        env = dict(os.environ, CALENDAR_CONNECTOR_HOME=str(self.profile), CALENDAR_ACCOUNT=account, QQCLI_DB_KEY=key)
        env.pop("WX_DAEMON_MODE", None)
        env.pop("CALENDAR_GROUP_ID", None)
        result = subprocess.run(
            [str(CONNECTORS / PINS["qq"]["binary"]), "init", "--account", account, "--consent-decrypt", "--json"],
            cwd=self.profile, env=env, capture_output=True, timeout=15,
        )
        text = result.stdout.decode("utf8", "replace") + result.stderr.decode("utf8", "replace")
        self.assertNotIn(key, text)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("执行 sqlcipher 失败", text)
        clean = self.profile / "decrypted" / "nt_msg_clean.db"
        self.assertTrue(clean.is_file())
        self.assertEqual(clean.read_bytes(), payload[1024:])

    def test_qq_lists_group_names_and_reads_group_messages(self):
        account = "123456789"
        database = self.root / account / "nt_qq" / "nt_db" / "nt_msg.db"
        database.parent.mkdir(parents=True)
        with closing(sqlite3.connect(database)) as connection:
            connection.execute(
                'CREATE TABLE dataline_msg_table ("40001" INTEGER, "40020" TEXT, "40027" INTEGER, "40033" INTEGER, "40050" INTEGER, "40013" INTEGER, "40800" BLOB, "40093" TEXT)'
            )
            connection.execute(
                'INSERT INTO dataline_msg_table VALUES (99, "u_not_a_group", 1, 1, 1700000000, 0, X\'6869\', "dataline")'
            )
            connection.execute(
                'CREATE TABLE group_msg_table ("40001" INTEGER, "40020" TEXT, "40027" INTEGER, "40033" INTEGER, "40050" INTEGER, "40013" INTEGER, "40800" BLOB, "40093" TEXT)'
            )
            connection.execute(
                "INSERT INTO group_msg_table VALUES (42, 'u_sender', 10001, 20001, 1700000001, 1, X'6869', 'nick')"
            )
            connection.execute(
                "INSERT INTO group_msg_table VALUES (43, 'u_sender', 10003, 20001, 1700000002, 0, X'6869', 'nick')"
            )
            connection.commit()
        info = database.parent / "group_info.db"
        with closing(sqlite3.connect(info)) as connection:
            connection.execute('CREATE TABLE group_list ("60001" INTEGER, "60007" TEXT)')
            connection.execute('CREATE TABLE group_detail_info_ver1 ("60001" INTEGER, "60007" TEXT)')
            connection.execute("INSERT INTO group_detail_info_ver1 VALUES (10001, '旧名')")
            connection.execute("INSERT INTO group_detail_info_ver1 VALUES (10002, '只有名单')")
            connection.execute("INSERT INTO group_detail_info_ver1 VALUES (10003, '已退出')")
            connection.execute("INSERT INTO group_list VALUES (10001, '课程群')")
            connection.execute("INSERT INTO group_list VALUES (10002, '只有名单')")
            connection.execute("INSERT INTO group_list VALUES (10005, '课程群')")
            connection.commit()
        (self.profile / "config.toml").write_text(
            "db_path = " + json.dumps(str(database)) + "\n" + 'db_uin = "' + account + '"\n',
            encoding="utf8",
        )
        listed = self.invoke("qq", ["contacts", "--kind", "group", "--limit", "50", "--json"])
        self.assertEqual(listed.returncode, 0, listed.stderr.decode("utf8", "replace"))
        contacts = json.loads(listed.stdout)
        by_id = {item["id"]: item["name"] for item in contacts if item["kind"] == "group"}
        self.assertEqual(
            by_id,
            {"group:10001": "课程群", "group:10002": "只有名单", "group:10005": "课程群"},
        )
        self.assertNotIn("group:10003", by_id)
        self.assertNotIn("group:u_not_a_group", by_id)
        history = self.invoke("qq", ["history", "group:10001", "--limit", "20", "--json"])
        self.assertEqual(history.returncode, 0, history.stderr.decode("utf8", "replace"))
        compact = "".join(history.stdout.decode("utf8", "replace").split())
        self.assertIn('"id":42', compact)
        self.assertNotIn('"id":99', compact)
        self.assertNotIn('"id":43', compact)

    def test_wechat_rejects_wrong_account_before_any_process_scan(self):
        other = self.root / "wxid_other_fixture" / "db_storage"
        other.mkdir(parents=True)
        (self.profile / "config.json").write_text(json.dumps({"db_dir": str(other)}), encoding="utf8")
        result = self.invoke("wechat", ["init", "--force"], account="wxid_missing_fixture")
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse((self.profile / "all_keys.json").exists())
        self.assertNotIn(b"WeChat PID", result.stderr)


if __name__ == "__main__":
    unittest.main()
