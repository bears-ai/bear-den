// App-shell cache so the installed PWA opens offline. Data lives in IndexedDB via y-indexeddb.
const CACHE = 'cabinet-spike-__BUILD__'; // replaced per build so a new bundle never serves stale
self.addEventListener('install', (e) => {
  e.waitUntil(
    (async () => {
      const list = await (await fetch('/precache.json', { cache: 'no-store' })).json();
      await (await caches.open(CACHE)).addAll(list);
      await self.skipWaiting();
    })(),
  );
});
self.addEventListener('activate', (e) =>
  e.waitUntil(
    (async () => {
      for (const k of await caches.keys()) if (k !== CACHE) await caches.delete(k);
      await self.clients.claim();
    })(),
  ),
);
self.addEventListener('fetch', (e) => {
  const u = new URL(e.request.url);
  if (e.request.method !== 'GET' || u.origin !== location.origin || u.pathname.startsWith('/api/') || u.pathname.startsWith('/ws/')) return;
  e.respondWith(
    (async () => {
      const cache = await caches.open(CACHE);
      const hit = await cache.match(e.request, { ignoreSearch: true });
      if (hit) return hit;
      try {
        const res = await fetch(e.request);
        if (res.ok) cache.put(e.request, res.clone());
        return res;
      } catch {
        return (await cache.match('/')) ?? Response.error();
      }
    })(),
  );
});
