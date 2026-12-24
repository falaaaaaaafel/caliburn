import { api, button, h, show } from "/common.js";

const query = new URLSearchParams(location.search);
const url = query.get("url") || "";
const host = (() => { try { return new URL(url).host; } catch { return ""; } })();

const REASONS = {
  "failed": `${host} did not answer over a secure connection. The site may not offer one, or something on the way is blocking it.`,
  "certificate": `${host} does offer a secure connection, but cannot prove that it is ${host}. The site may be set up badly, or someone may be pretending to be it.`,
  "sent-back": `${host} answers over a secure connection only to send you back to an unprotected one.`,
  "form": `This page wants to send what you entered to ${host} without encryption.`,
};

const lock = document.createElementNS("http://www.w3.org/2000/svg", "svg");
lock.setAttribute("viewBox", "0 0 24 24");
lock.setAttribute("class", "mark");
lock.setAttribute("aria-hidden", "true");
const path = document.createElementNS("http://www.w3.org/2000/svg", "path");
path.setAttribute("d", "M12 17c1.1 0 2-.9 2-2s-.9-2-2-2-2 .9-2 2 .9 2 2 2zm6-9h-1V6c0-2.76-2.24-5-5-5S7 3.24 7 6h1.9c0-1.71 1.39-3.1 3.1-3.1s3.1 1.39 3.1 3.1v2H6c-1.1 0-2 .9-2 2v10c0 1.1.9 2 2 2h12c1.1 0 2-.9 2-2V10c0-1.1-.9-2-2-2z");
lock.append(path);

function back() {
  if (history.length > 1) history.back();
  else location.replace("caliburn://newtab/");
}

if (!host || !url.startsWith("http://")) {
  show(h("main", {}, h("h1", {}, "There is nothing to show here"), h("div", { class: "actions" }, button("Go back", back, "primary"))));
} else {
  const form = query.get("why") === "form";
  show(h("main", {},
    lock,
    h("h1", {}, "This site has no secure connection"),
    h("p", { class: "lead" }, form ? `Caliburn stopped before anything was sent to ${host}.` : `Caliburn stopped before it opened ${host}.`),
    h("p", { class: "why", role: "alert" }, REASONS[query.get("why")] ?? REASONS.failed),
    h("div", { class: "actions" },
      button("Go back", back, "primary"),
      form ? null : button("Try again", () => location.replace(url), "text")),
    h("details", {}, h("summary", {}, "Continue without protection"), h("div", { class: "advanced" },
      h("p", { class: "risk" }, `Everyone between you and ${host} can read what you do there and change what you see. Do not enter a password or card number. Caliburn remembers this choice for ${host} only until you close it.`),
      h("div", { class: "actions" }, button(`Open ${host} without protection`, async () => {
        const answer = await api("insecure/continue", { url });
        location.replace(answer.url);
      }, "text danger"))))));
  document.querySelector(".actions button")?.focus();
}
