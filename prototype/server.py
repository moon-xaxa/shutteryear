"""Starts Shutteryear: a small web server that only this computer can reach, and the interface in the browser.

Every request needs the secret token that is created at each start. Nothing is sent to the internet.
"""
import http.server
import json
import os
import secrets
import subprocess
import sys
import threading
import time
import webbrowser

HERE = os.path.dirname(os.path.abspath(__file__))
IDLE_MINUTES = 15           # ends by itself when the browser tab has been closed that long


def pick(title, start):
    """Folder dialog of the system. Runs in its own process because tkinter wants the main thread."""
    import tkinter
    from tkinter import filedialog
    root = tkinter.Tk()
    root.withdraw()
    root.attributes("-topmost", True)
    path = filedialog.askdirectory(parent=root, title=title, initialdir=start or None)
    sys.stdout.buffer.write(json.dumps(os.path.normpath(path) if path else "").encode())


class App:
    def __init__(self):
        import engine
        self.e = engine
        self.token, self.lock, self.idle = secrets.token_urlsafe(24), threading.Lock(), 0
        self.job, self.thread, self.kind, self.result = engine.Job(), None, None, None
        self.scanned = self.plan = self.settings = self.folders = None
        self.cache, self.target, self.picking = {}, None, False

    @property
    def busy(self):
        return bool(self.thread and self.thread.is_alive())

    def start(self, kind, work):
        with self.lock:
            if self.busy:
                raise self.e.Problem("busy")
            self.job, self.kind, self.result = self.e.Job(), kind, None

            def body():
                try:
                    self.result = {"ok": work()}
                except self.e.Cancelled:
                    self.result = {"cancelled": True}
                except self.e.Problem as p:
                    self.result = {"problem": p.code, "values": p.values}
                except Exception as x:              # shown in the interface instead of getting lost
                    self.result = {"problem": "unexpected", "values": {"detail": f"{type(x).__name__}: {x}"}}
            self.thread = threading.Thread(target=body)
            self.thread.start()
        return {}

    # ---- requests of the interface, one method each

    def do_pick(self, title="", start=""):
        if self.picking:
            return {"path": ""}
        self.picking = True
        try:
            r = subprocess.run([sys.executable, os.path.abspath(__file__), "--pick", str(title), str(start)], capture_output=True,
                               creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))
            if r.returncode or not r.stdout:        # some Linux systems have Python without tkinter
                raise self.e.Problem("no_dialog")
            return {"path": json.loads(r.stdout)}
        finally:
            self.picking = False

    def do_check(self, source="", target=""):
        """Is this pair of folders possible? Also lists earlier runs in the target."""
        r = {"problem": None, "history": self.e.history(target) if os.path.isabs(target) else []}
        self.target = target if r["history"] else self.target
        try:
            self.e.check_folders(source, target)
        except self.e.Problem as p:
            r["problem"] = p.code
        return r

    def do_scan(self, source, target):
        def work():
            self.e.check_folders(source, target)
            self.scanned = self.plan = None
            self.scanned, self.folders, self.cache = self.e.scan(source, target, self.job), (source, target), {}
            return {"files": len(self.scanned["files"])}
        return self.start("scan", work)

    def do_plan(self, **options):
        def work():
            if not self.scanned:
                raise self.e.Problem("no_scan")
            allowed = ("mode", "order", "overrides", "shifts", "keep", "layout", "copy", "duplicates", "language")
            s = self.e.Settings(*self.folders, **{k: options[k] for k in allowed if k in options})
            self.plan = None
            plan = self.e.make_plan(self.scanned, s, self.job, self.cache)
            self.plan, self.settings = plan, s
            return self.e.summary(plan, self.scanned)
        return self.start("plan", work)

    def do_files(self, bucket):
        plan = self.plan
        return self.e.listing(plan, bucket) if plan else {"total": 0, "files": []}

    def do_run(self):
        def work():
            plan, self.plan = self.plan, None       # one plan is carried out once
            if not plan:
                raise self.e.Problem("no_scan")
            r = self.e.run(plan, self.settings, self.job)
            self.scanned, self.target = None, self.settings.target
            return r
        return self.start("run", work)

    def do_undo(self, target, run):
        self.target = target
        return self.start("undo", lambda: self.e.undo(target, run, self.job))

    def do_cancel(self):
        self.job.cancelled = True
        return {}

    def do_status(self):
        j = self.job
        busy = self.busy
        return {"busy": busy, "kind": self.kind, "phase": j.phase, "done": j.done, "total": j.total, "current": j.current,
                "result": None if busy else self.result}

    def do_open(self, reports=False):
        folder = os.path.join(self.target or "", self.e.REPORTS if reports else "")
        if self.target and os.path.isdir(folder):
            if os.name == "nt":
                os.startfile(folder)
            else:
                subprocess.Popen(["open" if sys.platform == "darwin" else "xdg-open", folder])
        return {}

    def do_quit(self):
        if self.busy:
            raise self.e.Problem("busy")
        threading.Timer(0.3, self.server.shutdown).start()
        return {}


class Handler(http.server.BaseHTTPRequestHandler):
    app = None
    timeout = 30

    def log_message(self, *a):
        pass

    def allowed(self, token):
        host = f"127.0.0.1:{self.server.server_address[1]}"
        origin = self.headers.get("Origin")
        return (self.headers.get("Host") == host and origin in (None, "http://" + host)
                and secrets.compare_digest((token or "").encode(), self.app.token.encode()))

    def answer(self, code, body, kind="application/json", **extra):
        self.send_response(code)
        for k, v in {"Content-Type": kind + "; charset=utf-8", "Content-Length": len(body), "Cache-Control": "no-store",
                     "X-Content-Type-Options": "nosniff", "Referrer-Policy": "no-referrer", **extra}.items():
            self.send_header(k, str(v))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        if not self.allowed(self.path.removeprefix("/?")):
            return self.answer(403, b"{}")
        nonce = secrets.token_urlsafe(12)
        with open(os.path.join(HERE, "ui", "index.html"), encoding="utf-8") as h:
            page = h.read().replace("%TOKEN%", self.app.token).replace("%NONCE%", nonce)
        policy = f"default-src 'none'; style-src 'unsafe-inline'; script-src 'nonce-{nonce}'; connect-src 'self'; img-src data:; " \
                 "base-uri 'none'; form-action 'none'; frame-ancestors 'none'"
        self.answer(200, page.encode(), "text/html", **{"Content-Security-Policy": policy})

    def do_POST(self):
        if not self.allowed(self.headers.get("X-Token")):
            return self.answer(403, b"{}")
        self.app.idle = 0
        method = getattr(self.app, "do_" + self.path.removeprefix("/api/"), None) if self.path.startswith("/api/") else None
        if not method:
            return self.answer(404, b"{}")
        try:
            size = int(self.headers.get("Content-Length") or 0)
            if size > 1 << 22:
                return self.answer(413, b"{}")
            r = method(**json.loads(self.rfile.read(size) or b"{}"))
        except self.app.e.Problem as p:
            r = {"problem": p.code, "values": p.values}
        except (TypeError, ValueError):
            return self.answer(400, b"{}")
        self.answer(200, json.dumps(r).encode())


def make_server():
    app = App()
    handler = type("H", (Handler,), {"app": app})
    app.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
    return app, f"http://127.0.0.1:{app.server.server_address[1]}/?{app.token}"


def main():
    app, url = make_server()

    def watch():
        while app.idle < IDLE_MINUTES * 2:
            time.sleep(30)                  # standby does not count
            app.idle = 0 if app.busy or app.picking else app.idle + 1
        app.server.shutdown()
    threading.Thread(target=watch, daemon=True).start()
    if "--no-browser" in sys.argv:
        print(url, flush=True)
    else:
        webbrowser.open(url)
    app.server.serve_forever()


if __name__ == "__main__":
    sys.dont_write_bytecode = True
    if sys.version_info < (3, 12):
        sys.exit("Shutteryear needs Python 3.12 or newer.")
    if sys.argv[1:2] == ["--pick"]:
        pick(*sys.argv[2:4])
    else:
        main()
