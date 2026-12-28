#!/usr/bin/env python3
"""The same as proof-pdf.mjs in the WebKitGTK of this Linux, off screen: the page is served as Tauri serves it there, from
tauri://localhost with the CSP of the app.   python3 tools/proof-pdf-gtk.py <output directory> [a directory with more PDFs]
Needs gir1.2-webkit2-4.1 and python3-gi, and no build."""
import base64, json, os, sys
import gi
for name, version in (("Gtk", "3.0"), ("WebKit2", "4.1"), ("Soup", "3.0")):
    gi.require_version(name, version)
from gi.repository import Gio, GLib, Gtk, Soup, WebKit2

here = os.path.dirname(os.path.abspath(__file__))
app, out = os.path.dirname(here), sys.argv[1] if len(sys.argv) > 1 else "tmp/pdf-gtk"
os.makedirs(out, exist_ok=True)
read = lambda path: open(path, encoding="utf8").read()
csp = json.loads(read(f"{app}/tauri.conf.json"))["app"]["security"]["csp"]
TYPES = {".html": "text/html", ".js": "text/javascript", ".mjs": "text/javascript", ".json": "application/json"}
missing, answer = [], {}


def serve(request):
    path = request.get_path()
    file = f"{app}/ui{path}"
    if path == "/":
        body, kind = b"<!doctype html><meta charset=utf-8>", "text/html"
    elif os.path.isfile(file):
        body, kind = open(file, "rb").read(), TYPES.get(os.path.splitext(path)[1], "application/octet-stream")
    else:
        missing.append(path)
        return request.finish_error(GLib.Error(f"no {path}"))
    response = WebKit2.URISchemeResponse.new(Gio.MemoryInputStream.new_from_bytes(GLib.Bytes.new(body)), len(body))
    response.set_status(200, None)
    response.set_content_type(kind)
    headers = Soup.MessageHeaders.new(Soup.MessageHeadersType.RESPONSE)
    headers.append("Content-Security-Policy", csp)
    response.set_http_headers(headers)
    request.finish_with_response(response)


def answered(view, result):
    try:
        answer.update(json.loads(view.call_async_javascript_function_finish(result).to_string()))
    except GLib.Error as e:
        print("the page failed:", e.message)
    Gtk.main_quit()


def loaded(view, event):
    if event != WebKit2.LoadEvent.FINISHED:
        return
    folders = [f"{here}/pdf-samples", *sys.argv[2:3]]
    samples = [[f, base64.b64encode(open(f"{d}/{f}", "rb").read()).decode()] for d in folders for f in sorted(os.listdir(d)) if f.endswith(".pdf")]
    source = read(f"{here}/pdf-in-page.js")
    source = source[source.index("async (samples)"):].strip()
    view.call_async_javascript_function(f"return JSON.stringify(await ({source})({json.dumps(samples)}));", -1, None, None, None, None, answered)


context = WebKit2.WebContext.new_ephemeral()
context.register_uri_scheme("tauri", serve)
context.get_security_manager().register_uri_scheme_as_secure("tauri")
view = WebKit2.WebView.new_with_context(context)
view.get_settings().set_enable_write_console_messages_to_stdout(True)
window = Gtk.OffscreenWindow()
window.add(view)
window.show_all()
view.connect("load-changed", loaded)
view.load_uri("tauri://localhost/")
GLib.timeout_add_seconds(180, Gtk.main_quit)
Gtk.main()

got = answer.get("out", {})
print(json.dumps(got, ensure_ascii=False, indent=1))
for name, url in answer.get("shots", {}).items():
    open(f"{out}/{name}.jpg", "wb").write(base64.b64decode(url.split(",")[1]))
wrong = [name for name, want in json.loads(read(f"{here}/pdf-samples/expect.json")).items()
         if (got.get(name) != want if isinstance(want, list) else {k: got.get(name, {}).get(k) for k in want} != want)]
wrong += [f"{name}, page {n}: not drawn" for name, r in got.items() if isinstance(r, dict) for n, d in r.get("drawn", {}).items() if d["dark"] <= 300 or max(d["size"]) != 1600]
wrong += [f"asked for {path}, which is not there" for path in missing]
version = ".".join(str(f()) for f in (WebKit2.get_major_version, WebKit2.get_minor_version, WebKit2.get_micro_version))
print(f"WebKitGTK {version}:", "; ".join(wrong) or "ok")
sys.exit(1 if wrong else 0)
