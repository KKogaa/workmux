const CACHE = "workmux-shell-v9";
const SHELL = [
  "/",
  "/app.css",
  "/graph.css",
  "/app.js",
  "/format.js",
  "/agents-view.js",
  "/graph-model.js",
  "/graph-layout.js",
  "/graph-camera.js",
  "/graph-draw.js",
  "/graph-detail.js",
  "/graph-view.js",
  "/bots-view.js",
  "/bot-page.js",
  "/quota-view.js",
  "/agent-actions.js",
  "/agent-detail.js",
  "/chat-view.js",
  "/markdown.js",
  "/manifest.webmanifest",
  "/icon.svg",
  "/icon-192.png",
  "/icon-512.png",
];

const deleteOldCaches = async () => {
  const names = await caches.keys();
  await Promise.all(names.filter((name) => name !== CACHE).map((name) => caches.delete(name)));
};

self.addEventListener("install", (event) => {
  event.waitUntil(caches.open(CACHE).then((cache) => cache.addAll(SHELL)));
  self.skipWaiting();
});

self.addEventListener("activate", (event) => {
  event.waitUntil(deleteOldCaches().then(() => self.clients.claim()));
});

self.addEventListener("fetch", (event) => {
  const url = new URL(event.request.url);
  if (event.request.method !== "GET" || !SHELL.includes(url.pathname)) return;
  event.respondWith(
    fetch(event.request)
      .then((response) => {
        const copy = response.clone();
        if (response.ok) caches.open(CACHE).then((cache) => cache.put(event.request, copy));
        return response;
      })
      .catch(() => caches.match(event.request)),
  );
});
