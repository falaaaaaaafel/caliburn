// A page as heavy as its address asks for: ?name=…&heap=<MB of JavaScript objects>&cards=<pictures with text>&video&draft
"use strict";
const ask = new URLSearchParams(location.search);
const name = ask.get("name");
document.title = name;

// Objects like an app's: many small ones that point to each other.
const store = [];
const OBJECTS_PER_MB = 9000;
for (let i = 0; i < Number(ask.get("heap")) * OBJECTS_PER_MB; i++) {
  store.push({ id: i, title: `Entry ${i} of ${name}`, seen: false, parent: store[i >> 1], tags: [i % 7, i % 11, i % 13] });
}
window.store = store;

const main = document.querySelector("main");
for (let i = 0; i < Number(ask.get("cards")); i++) {
  const card = document.createElement("article");
  card.innerHTML = `<a href="#${i}"><img src="picture.jpg?${name}-${i}" loading="lazy"></a><h3><span>Card</span> <span>${i}</span></h3>` +
    "<p>" + "<span>Some <b>words</b> about it. </span>".repeat(8) + "</p><button>Like</button> <button>Later</button>";
  main.append(card);
}

let video;
if (ask.has("video")) {
  video = document.createElement("video");
  Object.assign(video, { src: "video.webm", loop: true, muted: true, autoplay: true });
  document.querySelector("#top").append(video);
}

if (ask.has("draft")) {
  const text = document.createElement("textarea");
  document.querySelector("#top").append(text);
  text.value = "Dear Guinevere,"; // not what the page came with, so somebody wrote it
}

const report = (what) => fetch("report", { method: "POST", body: JSON.stringify({ name, what, time: Date.now(), frames: video?.getVideoPlaybackQuality().totalVideoFrames, dropped: video?.getVideoPlaybackQuality().droppedVideoFrames, played: video?.currentTime }) });
addEventListener("load", () => requestAnimationFrame(() => setTimeout(() => report("ready"))));
// A page that sleeps is silent.
setInterval(() => report("awake"), 1000);
