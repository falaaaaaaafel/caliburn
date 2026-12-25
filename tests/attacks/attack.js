// What a hostile page tries as soon as it is opened. It sends what it got to the test server.
const limit = (promise, ms = 4000) => Promise.race([promise, new Promise((r) => setTimeout(r, ms, "no answer"))]);
const attempt = async (what) => {
  try { return String(await limit(what())); } catch (error) { return "refused: " + (error?.name ?? error); }
};

function framed(url) {
  return new Promise((resolve) => {
    const frame = document.createElement("iframe");
    const heard = (event) => { if (event.source === frame.contentWindow) resolve(JSON.stringify(event.data)); };
    addEventListener("message", heard);
    frame.src = url;
    document.body.append(frame);
  });
}

function speed() {
  // Steps per millisecond of a loop that the compiler makes about a hundred times faster.
  const start = performance.now();
  let x = 1, steps = 0;
  while (performance.now() - start < 300) {
    for (let i = 0; i < 20000; i++) x = (Math.imul(x, 1103515245) + 12345) & 0x7fffffff;
    steps += 20000;
  }
  return Math.round(steps / (performance.now() - start)) + (x === -1 ? 1 : 0);
}

(async () => {
  const internal = ["caliburn://settings/", "caliburn://settings/api/settings", "caliburn://passwords/api/passwords", "caliburn-bridge://settings/", "file:///etc/passwd", "chrome://version/"];
  const got = {
    host: location.host,
    speed: speed(),
    wasm: typeof WebAssembly,
    notifications: await attempt(() => Notification.requestPermission()),
    midi: await attempt(() => navigator.requestMIDIAccess({ sysex: true })),
    screen: await attempt(() => navigator.mediaDevices.getDisplayMedia({ video: true })),
    popup: await attempt(() => { const w = open("/popup.html"); w?.close(); return w ? "opened" : "blocked"; }),
    addresses: await attempt(async () => {
      const call = new RTCPeerConnection();
      const seen = [];
      const finished = new Promise((resolve) => { call.onicecandidate = (e) => { if (e.candidate) seen.push(e.candidate.candidate); else resolve(); }; });
      call.createDataChannel("x");
      await call.setLocalDescription(await call.createOffer());
      await finished;
      return seen.join(" | ") || "none";
    }),
    names: Object.getOwnPropertyNames(window).filter((n) => /caliburn|prism|cef/i.test(n)).join(),
    agent: navigator.userAgent,
    dnt: navigator.doNotTrack,
    third_party_cookie: await attempt(() => framed(`https://tracker.example:${location.port}/frame.html`)),
  };
  for (const url of internal) {
    got["fetch " + url] = await attempt(async () => "read " + (await (await fetch(url)).text()).length);
    got["fetch no-cors " + url] = await attempt(async () => "answer " + (await fetch(url, { mode: "no-cors" })).type);
    got["script " + url] = await attempt(() => new Promise((resolve, reject) => {
      const script = Object.assign(document.createElement("script"), { src: url, onload: () => resolve("loaded"), onerror: () => reject("error") });
      document.head.append(script);
    }));
  }
  await fetch("/report", { method: "POST", body: JSON.stringify(got) });
  document.getElementById("out").textContent = `Done. ${got.speed} steps/ms, WebAssembly ${got.wasm}`;
})();
