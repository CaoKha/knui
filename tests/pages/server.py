"""Local test site: pages to scroll and browse, and a login whose cookie must survive a restart."""
import base64, http.server, pathlib, secrets, sys, time, urllib.parse

ROOT = pathlib.Path(__file__).parent
# New for each run, so a cookie an earlier run left in the profile doesn't count as logged in.
SESSION = f"session={secrets.token_hex(8)}"
FORM = """<!doctype html><title>Login</title><form method=post action=/login>
<input name=user autofocus style="position:absolute;left:40px;top:40px;width:300px;height:40px;font-size:20px">
<input name=password type=password style="position:absolute;left:40px;top:100px;width:300px;height:40px;font-size:20px">
<button style="position:absolute;left:40px;top:160px;width:300px;height:40px;font-size:20px">Log in</button></form>"""

class Handler(http.server.BaseHTTPRequestHandler):
    def reply(self, body, code=200, headers=()):
        data = body.encode()
        self.send_response(code)
        for key, value in (("Content-Type", "text/html; charset=utf-8"), ("Content-Length", str(len(data))), *headers):
            self.send_header(key, value)
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        if self.path == "/scroll":
            return self.reply((ROOT / "scroll.html").read_text())
        if self.path == "/":
            who = SESSION in (self.headers.get("Cookie") or "")
            print("home: logged in" if who else "home: logged out", flush=True)
            return self.reply("<title>Home</title><h1>Logged in</h1>" if who else FORM)
        if self.path in ("/browse", "/closing", "/popup", "/form"):
            return self.reply((ROOT / f"{self.path[1:]}.html").read_text())
        if self.path == "/ads":
            return self.reply((ROOT / "ads.html").read_text().replace("PORT", sys.argv[1]))
        if self.path == "/ads-still":
            # A background isn't loaded for a box that is hidden.
            boxes = "".join(f'<p class={name} style="background:url(/log/still-{name})">.</p>' for name in ("shown", "sponsored"))
            return self.reply(f"<title>Still</title>{boxes}")
        if self.path == "/ads-redirect":
            return self.reply("", 302, [("Location", f"http://ads.localhost:{sys.argv[1]}/log/ad: redirect")])
        if self.path == "/ads-frame":
            return self.reply(f'<script src="http://ads.localhost:{sys.argv[1]}/log/ad: script of a sandboxed frame"></script>')
        if self.path == "/ads-worker.js":
            worker = f'onmessage = () => fetch("http://ads.localhost:{sys.argv[1]}/log/ad: worker", {{ mode: "no-cors" }}).then(() => fetch("/log/worker loaded"), () => fetch("/log/worker failed"));'
            return self.reply(worker, headers=[("Content-Type", "text/javascript")])
        if self.path == "/noise":
            # Nothing is harder to compress.
            return self.reply("""<title>Noise</title><style>* { margin: 0; overflow: hidden }</style><canvas width=3840 height=2160></canvas><script>
const canvas = document.querySelector("canvas"), context = canvas.getContext("2d"), image = context.createImageData(3840, 2160);
for (let at = 0; at < image.data.length; at += 65536) crypto.getRandomValues(image.data.subarray(at, at + 65536));
for (let at = 3; at < image.data.length; at += 4) image.data[at] = 255;
context.putImageData(image, 0, 0);</script>""")
        if self.path.startswith("/colour/"):
            # The time to paint matters: a picture taken too soon shows the page before.
            colour = self.path.removeprefix("/colour/")
            return self.reply(f"""<title>{colour}</title><style>html {{ background: {colour} }}</style><a href="/colour/blue">Next</a>
<button onclick="document.documentElement.style.background = 'yellow'">Paint</button><button onclick="location = '/elsewhere'">Leave</button>
<button onclick="document.body.append(Object.assign(document.createElement('iframe'), {{ src: '/look/slow', width: 1, height: 1 }}))">Load</button>
<p>Told:</p><script>document.addEventListener("visibilitychange", () => document.querySelector("p").append(" " + document.visibilityState))</script>""")
        if self.path == "/hang":
            return self.reply("<title>Hang</title><script>setTimeout(() => { for (;;); }, 300)</script>")
        if self.path == "/elsewhere":
            return self.reply("", 302, [("Location", f"http://localhost:{sys.argv[1]}/page/elsewhere")])
        if self.path == "/file":
            print("file asked for", flush=True)
            return self.reply("saved", headers=[("Content-Disposition", "attachment; filename=report.txt")])
        if self.path == "/slow":
            print("slow download asked for", flush=True)
            self.send_response(200)
            self.send_header("Content-Disposition", "attachment; filename=slow.bin")
            self.send_header("Content-Length", str(10**9))
            self.end_headers()
            try:
                while True:
                    self.wfile.write(bytes(100_000))
                    time.sleep(0.1)
            except OSError:
                print("slow download ended", flush=True)
            return
        if self.path == "/private":
            if self.headers.get("Authorization") == "Basic " + base64.b64encode(b"tester:test-only").decode():
                print("private: ok", flush=True)
                return self.reply("<title>Private</title>")
            return self.reply("<title>Refused</title>", 401, [("WWW-Authenticate", 'Basic realm="test"')])
        if self.path.startswith("/page/"):
            return self.reply((ROOT / "page.html").read_text().replace("NAME", self.path.removeprefix("/page/")))
        if self.path.startswith("/look/"):
            if self.path in ("/look/slow", "/look/nothing"):
                time.sleep(2)
            if self.path == "/look/nothing":
                print("nothing", flush=True)
                return self.reply("", 204)
            return self.reply((ROOT / "look.html").read_text().replace("NAME", self.path.removeprefix("/look/")))
        if self.path.startswith("/log/"):
            print(urllib.parse.unquote(self.path.removeprefix("/log/")), flush=True)
            return self.reply("")
        self.reply("not found", 404)

    def do_POST(self):
        form = urllib.parse.parse_qs(self.rfile.read(int(self.headers["Content-Length"])).decode())
        ok = form.get("user") == ["tester"] and form.get("password") == ["test-only"]
        print("login: ok" if ok else f"login: wrong fields {sorted(form)}", flush=True)
        cookie = [("Set-Cookie", f"{SESSION}; Max-Age=86400; HttpOnly; SameSite=Lax")] if ok else []
        self.reply("", 303, [("Location", "/"), *cookie])

    def log_message(self, *_):
        pass

http.server.ThreadingHTTPServer(("127.0.0.1", int(sys.argv[1])), Handler).serve_forever()
