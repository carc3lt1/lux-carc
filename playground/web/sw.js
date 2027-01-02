const CACHE_NAME = "lux-playground-v5.7.0-notario1";
const PRECACHE_URLS = [
  "./",
  "./index.html",
  "./styles.css?v=5.7.0-notario1",
  "./ejemplos.js?v=5.7.0",
  "./app.js?v=5.7.0-notario1",
  "./worker.js?v=5.7.0",
  "./lux_playground.wasm?v=5.7.0",
  "./manifest.webmanifest",
  "./icon.svg",
  "./icon-192.png",
  "./icon-512.png",
  "./icon-maskable-512.png"
];

self.addEventListener("install", (event) => {
  event.waitUntil(
    caches
      .open(CACHE_NAME)
      .then((cache) => cache.addAll(PRECACHE_URLS))
      .then(() => self.skipWaiting())
  );
});

self.addEventListener("activate", (event) => {
  event.waitUntil(
    caches
      .keys()
      .then((keys) =>
        Promise.all(keys.filter((k) => k !== CACHE_NAME).map((k) => caches.delete(k)))
      )
      .then(() => self.clients.claim())
  );
});

self.addEventListener("fetch", (event) => {
  const req = event.request;
  if (req.method !== "GET") return;

  const url = new URL(req.url);
  if (url.origin !== self.location.origin) return;

  // Nunca interceptar repos APT/Termux ni el script instalador
  if (
    url.pathname.startsWith("/apt/") ||
    url.pathname.startsWith("/termux/") ||
    url.pathname === "/instalar.sh"
  ) {
    return;
  }

  // Navegación HTML: intenta red para recibir despliegues nuevos y cae a caché si no hay internet
  if (req.mode === "navigate") {
    event.respondWith(
      fetch(req)
        .then((resp) => {
          if (resp && resp.ok && !url.search) {
            const copia = resp.clone();
            caches.open(CACHE_NAME).then((c) => c.put("./index.html", copia)).catch(() => {});
          }
          return resp;
        })
        .catch(async () => {
          return (
            (await caches.match("./index.html")) ||
            (await caches.match("./")) ||
            Response.error()
          );
        })
    );
    return;
  }

  // Assets estáticos y WASM: cache-first para arranque instantáneo offline
  event.respondWith(
    caches.match(req).then((hit) => {
      if (hit) return hit;
      return caches.match(req, { ignoreSearch: true }).then((hitSinQuery) => {
        if (hitSinQuery) return hitSinQuery;
        return fetch(req).then((resp) => {
          if (resp && resp.ok) {
            const copia = resp.clone();
            caches.open(CACHE_NAME).then((c) => c.put(req, copia)).catch(() => {});
          }
          return resp;
        });
      });
    })
  );
});
