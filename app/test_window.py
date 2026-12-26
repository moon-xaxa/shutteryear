"""Uses the real window like a person: drag a folder, type, search, look, sort, undo, close in the middle.

  python test_window.py PROGRAM SECOND_DRIVE [FOLDER_FOR_PICTURES_OF_THE_WINDOW]

SECOND_DRIVE is a folder on another drive than the temporary folder. Only artificial files.
Linux needs WebKitWebDriver, xdotool, python3-gi and python3-xlib. Windows needs msedgedriver, and as an administrator
the registry value in .github/workflows/app.yml, because WebView2 then ignores the environment variable.
macOS has nothing to control the window of another program.
"""
import base64
import json
import os
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.join(HERE, "..", "prototype"))
from test_engine import jpg

PORT, DEBUG = 4455, 9222
WINDOWS = sys.platform == "win32"
ELEMENT = "element-6066-11e4-a52e-4f735466cecf"


def ask(method, path, body=None):
    data = None if body is None else json.dumps(body).encode()
    r = urllib.request.Request(f"http://127.0.0.1:{PORT}{path}", data, {"Content-Type": "application/json"}, method=method)
    try:
        with urllib.request.urlopen(r, timeout=30) as h:
            return json.load(h)["value"]
    except urllib.error.HTTPError as e:
        raise RuntimeError(e.read().decode()[:500]) from None


class Window:
    def __init__(self, program, pictures):
        options = {"webkitgtk:browserOptions": {"binary": os.path.abspath(program), "args": []}}
        if WINDOWS:
            subprocess.Popen([program], env=os.environ | {"WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS": f"--remote-debugging-port={DEBUG}"})
            for _ in range(300):
                with socket.socket() as c:
                    if c.connect_ex(("127.0.0.1", DEBUG)) == 0:
                        break
                time.sleep(0.1)
            options = {"browserName": "webview2", "ms:edgeOptions": {"debuggerAddress": f"127.0.0.1:{DEBUG}"}}
        self.s = "/session/" + ask("POST", "/session", {"capabilities": {"alwaysMatch": options}})["sessionId"]
        self.pictures = pictures

    def js(self, code, *args):
        return ask("POST", self.s + "/execute/sync", {"script": code, "args": args})

    def find(self, css):
        return ask("POST", self.s + "/element", {"using": "css selector", "value": css})[ELEMENT]

    def click(self, css):
        ask("POST", f"{self.s}/element/{self.find(css)}/click", {})

    def type(self, css, text):
        e = self.find(css)
        ask("POST", f"{self.s}/element/{e}/clear", {})
        ask("POST", f"{self.s}/element/{e}/value", {"text": text})

    def wait(self, code, seconds=20):
        end = time.time() + seconds
        while not (r := self.js("return " + code)):
            assert time.time() < end, f"never true: {code}\n{self.js('return document.body.innerText')}"
            time.sleep(0.05)
        return r

    def picture(self, name):
        if self.pictures:
            with open(os.path.join(self.pictures, name + ".png"), "wb") as h:
                h.write(base64.b64decode(ask("GET", self.s + "/screenshot")))


def close_like_a_person(program):
    """What the X in the corner sends."""
    if WINDOWS:
        subprocess.run(["taskkill", "/IM", os.path.basename(program)], check=True, capture_output=True)
        return
    from Xlib import X, display
    from Xlib.protocol import event
    d = display.Display()
    protocols, delete = d.intern_atom("WM_PROTOCOLS"), d.intern_atom("WM_DELETE_WINDOW")
    found = [w for w in d.screen().root.query_tree().children if w.get_wm_name() == "Shutteryear" and w.get_wm_protocols()]
    assert found, "no window"
    for w in found:
        w.send_event(event.ClientMessage(window=w, client_type=protocols, data=(32, [delete, X.CurrentTime, 0, 0, 0])))
    d.flush()


def running(program):
    name = os.path.basename(program)
    if WINDOWS:
        return name.lower() in subprocess.run(["tasklist", "/NH", "/FI", f"IMAGENAME eq {name}"], capture_output=True, text=True).stdout.lower()
    return bool(subprocess.run(["pgrep", "-x", name[:15]], capture_output=True).stdout)


DRAG = """
import sys, pathlib, gi
gi.require_version("Gtk", "3.0")
from gi.repository import Gtk, Gdk
w = Gtk.Window(type=Gtk.WindowType.POPUP)
w.set_default_size(40, 40)
w.move(900, 600)
b = Gtk.EventBox()
w.add(b)
b.drag_source_set(Gdk.ModifierType.BUTTON1_MASK, [], Gdk.DragAction.COPY)
b.drag_source_add_uri_targets()
b.connect("drag-data-get", lambda _w, _c, data, _i, _t: data.set_uris([pathlib.Path(sys.argv[1]).as_uri()]))
b.connect("drag-end", lambda *_: Gtk.main_quit())
w.show_all()
print("ready", flush=True)
Gtk.main()
"""


def drag(folder, x, y):
    """Drags a folder from another program to this place in the window."""
    p = subprocess.Popen(["/usr/bin/python3", "-c", DRAG, folder], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
    try:
        p.stdout.readline()
        time.sleep(0.5)
        steps = [("mousemove", 920, 620), ("mousedown", 1), ("mousemove", 890, 590), ("mousemove", 800, 560),
                 ("mousemove", x + 5, y + 2), ("mousemove", x, y), ("mouseup", 1)]
        for step in steps:
            subprocess.run(["xdotool", *map(str, step)], check=True)
            time.sleep(0.2)
        p.wait(10)
    finally:
        p.kill()


def tree(root):
    return sorted((os.path.relpath(os.path.join(r, n), root).replace(os.sep, "/"), os.path.getsize(os.path.join(r, n))) for r, _, f in os.walk(root) for n in f
                  if "Shutteryear reports" not in r)


def main(program, drive, pictures=None):
    with tempfile.TemporaryDirectory() as t, tempfile.TemporaryDirectory(dir=drive) as t2:
        assert os.stat(t).st_dev != os.stat(t2).st_dev, "SECOND_DRIVE is the same drive"
        source, target = os.path.join(t, "Fotos ä"), os.path.join(t, "Fotos ä", "Sortiert")
        os.makedirs(source + "/Trip")
        for i in range(1, 41):
            with open(f"{source}/Trip/IMG_{i:04}.jpg", "wb") as h:
                h.write(jpg(f"20{19 + i % 3}:{i // 3 % 12 + 1:02}:05 10:00:00", bytes([i])))
        odd = "no date &lt;b.jpg" if WINDOWS else "no date <b>.jpg"          # must not be read as HTML
        for n in (odd, "IMG-20210506-WA0001.jpg"):
            with open(f"{source}/Trip/{n}", "wb") as h:
                h.write(jpg(extra=n.encode()))
        before = tree(source)

        w = Window(program, pictures)
        w.wait("document.querySelector('#scan') !== null")
        assert w.js("return document.querySelector('#quit').hidden && document.querySelector('#scan').disabled")
        w.click("[data-lang=de]")
        if not WINDOWS:
            middle = "const r = document.querySelector(arguments[0]).getBoundingClientRect(); return [r.x + 60, r.y + r.height / 2]"
            drag(source, 700, 400)                                      # anywhere
            w.wait("document.querySelector('#source').value !== ''")
            assert w.js("return [source, target]") == [source, target], w.js("return [source, target]")
            drag(t2, *map(int, w.js(middle, "#target")))                # onto the field for the target
            w.wait("target !== source + '/Sortiert'")
            assert w.js("return [source, target]") == [source, t2]
            w.type("#target", " \ue003")                               # emptied again
            print("dragged")
        w.type("#source", source)
        assert w.js("return document.querySelector('#target').value") == target
        w.wait("!document.querySelector('#scan').disabled")
        w.picture("1 start")
        w.click("#scan")
        w.wait("document.querySelector('#run')")
        assert w.js("return document.querySelectorAll('.years td button').length") > 30
        # Colours of the months come from style attributes, which a wrong security rule would block.
        assert len(set(w.js("return [...document.querySelectorAll('.years td button')].map(b => getComputedStyle(b).backgroundColor)"))) > 1
        time.sleep(1.5 if pictures else 0)      # the colours of the months appear slowly
        w.picture("2 preview")
        w.click("[data-bucket=undated]")
        w.wait("document.querySelector('#files').open")
        assert odd in w.js("return document.querySelector('#files').innerText")
        w.picture("3 files")
        w.click("#close")
        assert tree(source) == before, "a preview must not move anything"
        w.click("#run")
        w.wait("document.querySelector('#undo_now')")
        w.picture("4 result")
        after = tree(source)
        assert len(after) == len(before) and all(p.startswith("Sortiert/") for p, _ in after), after
        w.click("#undo_now")
        w.wait("document.querySelector('#ask').open")
        w.picture("5 question")
        w.click("#ask button[value='']")
        w.wait("!document.querySelector('#ask').open")
        time.sleep(0.3)
        assert tree(source) == after, "no means no"
        w.click("#undo_now")
        w.click("#ask button.go")
        w.wait("document.querySelector('#again')")
        assert tree(source) == before
        print("sorted and undone")

        # Close in the middle of the work, between two drives.
        large, out = os.path.join(t, "large"), os.path.join(t2, "out")
        os.mkdir(large)
        for i in range(24):
            with open(f"{large}/IMG_{i:04}.jpg", "wb") as h:
                h.write(jpg(f"2021:{i % 12 + 1:02}:05 10:00:00", os.urandom(1 << 20) * 60))
        before = tree(large)
        w.click("#again")
        w.wait("document.querySelector('#source')")
        w.type("#source", large)
        w.type("#target", out)
        w.wait("!document.querySelector('#scan').disabled && document.querySelector('#target').value.endsWith('out')")
        time.sleep(0.4)
        w.click("#scan")
        w.wait("document.querySelector('#run')")
        w.click("#run")
        w.wait("job && job.phase === 'move' && job.done > 0")
        close_like_a_person(program)
        w.wait("document.querySelector('#ask').open")
        w.picture("6 close")
        w.click("#ask button.go")
        for _ in range(200):
            time.sleep(0.1)
            if not running(program):
                break
        else:
            raise AssertionError("the program did not end")
        moved = tree(out)
        assert 0 < len(moved) < 24, f"{len(moved)} moved"
        assert sorted(s for _, s in tree(large) + moved) == sorted(s for _, s in before)
        assert not [p for p, _ in moved if p.endswith("-part")], moved
        print("closed after", len(moved), "of 24 files, nothing lost")

        # After a restart the interrupted sorting can be undone.
        try:
            ask("DELETE", w.s)
        except (RuntimeError, OSError):
            pass                        # the window is already gone
        w = Window(program, pictures)
        w.wait("document.querySelector('#source')")
        w.type("#source", large)
        w.type("#target", out)
        w.wait("document.querySelector('[data-undo]')")
        w.click("[data-undo]")
        w.click("#ask button.go")
        w.wait("document.querySelector('#again')")
        assert tree(large) == before
        close_like_a_person(program)    # nothing is running: no question
        time.sleep(1)
        assert not running(program), "still running"
        print("undone after a restart, closed")


if __name__ == "__main__":
    if len(sys.argv) < 3:
        sys.exit(__doc__)
    os.environ.update(TAURI_AUTOMATION="true", TAURI_WEBVIEW_AUTOMATION="true", GDK_BACKEND="x11")
    name = os.path.join(os.environ.get("EDGEWEBDRIVER", ""), "msedgedriver") if WINDOWS else "WebKitWebDriver"
    driver = subprocess.Popen([name, f"--port={PORT}"] + ["--disable-build-check"] * WINDOWS)     # WebView2 is often a version behind
    try:
        time.sleep(0.5)
        main(*sys.argv[1:])
        print("OK")
    finally:
        driver.kill()
