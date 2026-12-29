const test = require("node:test");
const assert = require("node:assert/strict");
const vm = require("node:vm");
const fs = require("node:fs");
const script = fs.readFileSync(require.resolve("../src/remote_boot.js"), "utf8");

async function boot(request, hash = "", document, browser = {}) {
  const sources = [];
  const location = { protocol: "https:", pathname: "/", search: "", hash };
  class Events extends EventTarget {
    constructor() {
      super();
      sources.push(this);
    }
    close() {
      this.closed = true;
    }
  }
  const context = {
    ...browser,
    document: Object.assign(new EventTarget(), document),
    addEventListener: EventTarget.prototype.addEventListener.bind(new EventTarget()),
    location, console, URLSearchParams, TextDecoder, AbortController, AbortSignal,
    EventSource: Events, setTimeout, clearTimeout,
    history: { replaceState(_, title, url) { location.url = url; } },
    fetch(url, options) {
      if (url === "/api/remote/session") return Response.json({ authenticated: true });
      return request(url, options);
    },
  };
  context.window = context;
  vm.runInNewContext(script, context);
  assert.equal(await context.__bhRemoteBoot(), true);
  return { bridge: context.__TAURI_INTERNALS__, sources, location };
}

const frame = JSON.stringify({ index: 0, message: { type: "batch", events: [] }, end: false });
const end = JSON.stringify({ index: 1, end: true });

test("a complete stream delivers ordered packets", async () => {
  const { bridge } = await boot(() => new Response(frame + "\n" + end));
  const seen = [];
  const id = bridge.transformCallback(packet => seen.push(packet.index));
  await bridge.invoke("send_prompt", { onFrame: "__CHANNEL__:" + id });
  assert.deepEqual(seen, [0, 1]);
});

for (const [name, body] of Object.entries({
  truncated: frame,
  malformed: frame + "\ninvalid\n" + end,
  missing: end,
  duplicate: frame + "\n" + frame + "\n" + end,
})) {
  test("rejects " + name + " response packets", async () => {
    const { bridge } = await boot(() => new Response(body));
    const id = bridge.transformCallback(() => {});
    await assert.rejects(bridge.invoke("send_prompt", { onFrame: "__CHANNEL__:" + id }),
      error => error.code === "network_unreachable");
  });
}

test("invalid JSON and missing result fields are never treated as success", async () => {
  for (const body of ["invalid", "{}", "null"]) {
    const { bridge } = await boot(() => new Response(body));
    await assert.rejects(bridge.invoke("settings_get"));
  }
});

test("pairing preserves special characters and clears the fragment", async () => {
  let sent;
  const { location } = await boot((url, options) => {
    assert.equal(url, "/api/remote/pair");
    sent = JSON.parse(options.body);
    return Response.json({ ok: true });
  }, "#pair=A%2BB%2FC");
  assert.deepEqual(sent, { token: "A+B/C", remember: false });
  assert.equal(location.url, "/");
});

test("event loss and reopening refresh subscribed state without duplicating callbacks", async () => {
  const { bridge, sources } = await boot();
  let count = 0;
  const handler = bridge.transformCallback(() => count++);
  await bridge.invoke("plugin:event|listen", { event: "sessions-changed", handler });
  sources[0].onopen();
  sources[0].dispatchEvent(new Event("resync"));
  sources[0].onopen();
  assert.equal(count, 2);
  await bridge.invoke("plugin:event|unlisten", { event: "sessions-changed", eventId: handler });
  sources[0].dispatchEvent(new Event("resync"));
  assert.equal(count, 2);
});

test("concurrent session failures share one sign-in form and reopen live events", async () => {
  class Element extends EventTarget {
    constructor(name) {
      super();
      this.name = name;
      this.children = [];
    }
    appendChild(child) {
      child.parentNode = this;
      this.children.push(child);
    }
    removeChild(child) {
      this.children.splice(this.children.indexOf(child), 1);
    }
    setAttribute(key, value) {
      this[key] = value;
    }
    focus() {
      document.activeElement = this;
    }
  }
  const document = { body: new Element("body"), createElement: name => new Element(name) };
  let logins = 0;
  const { bridge, sources } = await boot(url => {
    if (url === "/api/remote/login") {
      logins++;
      return Response.json({ ok: true });
    }
    return Response.json({ error: { code: "unauthorized" } }, { status: 401 });
  }, "", document);
  let refreshed = 0;
  const handler = bridge.transformCallback(() => refreshed++);
  await bridge.invoke("plugin:event|listen", { event: "settings-changed", handler });
  sources[0].onopen();
  await assert.rejects(bridge.invoke("settings_get"));
  const form = document.body.children[0].children[0];
  form.children[2].children[1].value = "barry";
  form.children[3].children[1].value = "session-test";
  await assert.rejects(bridge.invoke("settings_get"));
  assert.equal(document.body.children[0].children[0], form);
  assert.equal(sources[0].closed, true);
  form.dispatchEvent(new Event("submit"));
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(logins, 1);
  assert.equal(document.body.children.length, 0);
  assert.equal(sources.length, 2);
  sources[1].onopen();
  assert.equal(refreshed, 1);
});

test("microphone permission is requested only on demand and denial never starts desktop capture", async () => {
  let requests = 0;
  let calls = 0;
  const { bridge } = await boot(() => calls++, "", undefined, {
    MediaRecorder: class {},
    OfflineAudioContext: class {},
    navigator: { mediaDevices: { async getUserMedia(options) {
      requests++;
      assert.equal(options.audio.channelCount, 1);
      throw new DOMException("Denied", "NotAllowedError");
    } } },
  });
  assert.equal(requests, 0);
  await assert.rejects(bridge.invoke("workflow", { line: "/voice" }),
    error => error.message.includes("Microphone access was denied"));
  assert.equal(requests, 1);
  assert.equal(calls, 0);
});

test("cancelling during a permission request releases a late microphone stream", async () => {
  let allow;
  let stopped = 0;
  const { bridge } = await boot(() => assert.fail("Cancelled audio must not be uploaded"), "", undefined, {
    MediaRecorder: class {},
    OfflineAudioContext: class {},
    navigator: { mediaDevices: { getUserMedia: () => new Promise(resolve => { allow = resolve; }) } },
  });
  const pending = bridge.invoke("workflow", { line: "/voice" });
  await bridge.invoke("workflow", { line: "/voice cancel" });
  allow({ getTracks: () => [{ stop() { stopped++; } }] });
  await pending;
  assert.equal(stopped, 1);
});
