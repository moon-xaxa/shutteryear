"""Tests for server.py: only this computer with the right token gets in, and the whole way works. Run: python test_server.py"""
import http.client
import json
import os
import threading
import time
import unittest

import engine
import server
from test_engine import Case, jpg


class Server(Case):
    def setUp(self):
        super().setUp()
        self.app, url = server.make_server()
        self.port = self.app.server.server_address[1]
        threading.Thread(target=self.app.server.serve_forever, daemon=True).start()

    def tearDown(self):
        self.app.server.shutdown()
        self.app.server.server_close()
        super().tearDown()

    def ask(self, method, path, body=None, **headers):
        c = http.client.HTTPConnection("127.0.0.1", self.port, timeout=10)
        c.request(method, path, body, headers)
        r = c.getresponse()
        data = r.read()
        c.close()
        return r.status, data

    def api(self, name, **body):
        status, data = self.ask("POST", "/api/" + name, json.dumps(body), **{"X-Token": self.app.token})
        self.assertEqual(status, 200)
        return json.loads(data)

    def wait(self):
        for _ in range(500):
            s = self.api("status")
            if not s["busy"]:
                return s["result"]
            time.sleep(0.01)

    def test_strangers_stay_out(self):
        t = self.app.token
        self.assertEqual(self.app.server.server_address[0], "127.0.0.1")
        for path, headers in (("/api/status", {}), ("/api/status", {"X-Token": "x"}), ("/api/status", {"X-Token": t, "Origin": "http://evil.example"}),
                              ("/api/status", {"X-Token": t, "Host": "evil.example"})):
            self.assertEqual(self.ask("POST", path, "{}", **headers)[0], 403)
        for path in ("/", "/?x", "/ui/index.html", "/../server.py"):
            self.assertEqual(self.ask("GET", path)[0], 403)
        self.assertEqual(self.ask("POST", "/api/nothing", "{}", **{"X-Token": t})[0], 404)
        self.assertEqual(self.ask("POST", "/api/scan", '{"x": 1}', **{"X-Token": t})[0], 400)
        status, page = self.ask("GET", "/?" + t)
        self.assertEqual((status, b"%TOKEN%" in page, b"%NONCE%" in page), (200, False, False))

    def test_whole_way(self):
        self.put("x/a.jpg", jpg("2021:03:05 10:00:00"))
        self.put("x/b.jpg", jpg())
        before = self.tree()
        self.assertEqual(self.api("check", source=self.source, target=self.source)["problem"], "same_folder")
        self.assertIsNone(self.api("check", source=self.source, target=self.target)["problem"])
        self.api("plan")
        self.assertEqual(self.wait()["problem"], "no_scan")
        self.api("scan", source=self.source, target=self.target)
        self.assertEqual(self.wait(), {"ok": {"files": 2}})
        self.api("plan", layout="year")
        self.assertEqual(self.wait()["ok"]["total"], 2)
        self.assertEqual(self.api("files", bucket="2021-03")["files"][0]["to"], "2021/a.jpg")
        self.assertEqual(self.tree(), before)
        self.api("run")
        r = self.wait()["ok"]
        self.assertEqual((r["done"], r["failed"]), (2, []))
        self.api("run")
        self.assertEqual(self.wait()["problem"], "no_scan", "a plan runs only once")
        self.assertTrue(self.api("check", source=self.source, target=self.target)["history"][0]["undo"])
        self.api("undo", target=self.target, run=r["run"])
        self.assertEqual(self.wait()["ok"]["undone"], 2)
        self.assertEqual(self.tree(), before)

    def test_folder_window(self):
        from unittest import mock
        for code, out, answer in ((0, b'"C:/x"', {"path": "C:/x"}), (0, b'""', {"path": ""}), (1, b"", {"problem": "no_dialog", "values": {}})):
            with mock.patch.object(server.subprocess, "run", return_value=mock.Mock(returncode=code, stdout=out)):
                self.assertEqual(self.api("pick", title="x"), answer)
        self.assertFalse(self.app.picking)

    def test_unexpected_error_is_reported(self):
        self.app.start("x", lambda: 1 / 0)
        self.assertEqual(self.wait()["problem"], "unexpected")


if __name__ == "__main__":
    unittest.main()
