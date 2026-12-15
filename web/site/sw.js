// Maatwerk in the browser, web extras phase F: the service worker that lets the app start without a network (a
// room with bad Wi-Fi, a train). Registered by main.js; its scope is the app's folder (/maatwerk/ behind
// the proxy, / on localhost). DESIGN "Web F offline".
//
// - The app shell (version.json's `files`: the page, main.js, the wasm modules, the workers, the help page) is kept
//   per build in a cache of its own (`mw-shell-<build>`) and served from there. Each start asks the network for
//   version.json (at most VERSION_WAIT_MS): a new build is downloaded whole (at most SHELL_WAIT_MS, else it goes on
//   in the background and the next start has it), then served, and the older shells are deleted. So a new version
//   (phase D's "Herladen") replaces the old one at the next load, and a page never mixes the files of two builds.
// - data/index.json: the network first (at most INDEX_WAIT_MS), the last copy when it does not answer.
// - The songs' files (data/…): from the cache once fetched (a package's files never change: data/p<pk>/…, the
//   server sends them as immutable). At most DATA_CAP bytes (or half of what the browser allows this site): the
//   songs used longest ago go first, a song's files together; files of packages no longer in index.json go when a
//   fresh index.json comes in. Not in the cache and no network: 503 with X-Maatwerk-Offline (main.js says so).
// - The shared audio (after 0.7.0, part 3): the server keeps each transcoded file once, data/a/<key>.opus (the
//   sha256 of its lossless source and the bitrate), for every package with that source; the package's song files
//   and stems manifests name it (/a/<key>.opus: relative to data/). Kept like a package's files (each file on its
//   own in the order of use), and as long as a song of a fresh index.json still names it (its song file and
//   manifest read, from the cache or the network): an upload that changes one song makes this browser download
//   that song's new files only.
// - Everything else (api/, report, log, login/, logout/, beheer/, mijn-gegevens/, privacy/, …) is never touched:
//   the browser asks the server as if there were no service worker.
'use strict';

const SCOPE = new URL(self.registration.scope);
const BASE = SCOPE.pathname;
const SHELL = 'mw-shell-';
const DATA = 'mw-data';
const META = 'mw-meta';
const INDEX = 'data/index.json';
const SHARED = 'data/a/';
const VERSION_WAIT_MS = 1500;
const SHELL_WAIT_MS = 15000;
const INDEX_WAIT_MS = 3000;
const DATA_CAP = 1.5 * 1024 * 1024 * 1024;
const OFFLINE = 'X-Maatwerk-Offline';
const ISOLATION = {
	'Cross-Origin-Opener-Policy': 'same-origin',
	'Cross-Origin-Embedder-Policy': 'require-corp',
	'Cross-Origin-Resource-Policy': 'same-origin',
};

const url = (rel) => new URL(rel, SCOPE).href;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const json = (v) => new Response(JSON.stringify(v), { headers: { 'Content-Type': 'application/json' } });

// ------------------------------------------------------------------------------------------------- the app shell

let current = null;            // the shell this worker serves: { build, files: Set }
const downloads = new Map();   // build → the download under way

// The build on the server now (version.json, never from a cache), or null (no answer, not logged in, an older
// bundle without `build`/`files`).
async function latest() {
	try {
		const r = await fetch(url('version.json'), { cache: 'no-store', credentials: 'same-origin' });
		if (!r.ok || r.redirected) return null;
		const v = await r.json();
		return v && typeof v.build === 'string' && v.build && Array.isArray(v.files) ? v : null;
	} catch (e) {
		return null;
	}
}

// The complete shell of `build` (its manifest is written last), or null.
async function shell(build) {
	if (!(await caches.has(SHELL + build))) return null;
	const m = await (await caches.open(SHELL + build)).match(url('__mw/manifest'));
	if (!m) return null;
	const v = await m.json();
	return { build, files: new Set(v.files), at: v.at || 0 };
}

async function newest() {
	let best = null;
	for (const name of await caches.keys()) {
		if (!name.startsWith(SHELL)) continue;
		const s = await shell(name.slice(SHELL.length));
		if (s && (!best || s.at > best.at)) best = s;
	}
	return best;
}

// Downloads every file of build `v` into its own cache; the manifest last (a shell without it is incomplete). A
// failure, or version.json changing meanwhile (an update on the server), deletes it: tried again at a next start.
function download(v) {
	if (!downloads.has(v.build)) {
		const name = SHELL + v.build;
		const run = (async () => {
			const cache = await caches.open(name);
			try {
				await Promise.all(v.files.map(async (f) => {
					const r = await fetch(new Request(url(f), { cache: 'no-cache', credentials: 'same-origin' }));
					// A login page instead of the app (logged out) is never kept.
					if (!r.ok || r.redirected || r.type !== 'basic') throw new Error(`${f}: HTTP ${r.status}`);
					if (f === './' && !(r.headers.get('Content-Type') || '').startsWith('text/html')) throw new Error('./: geen pagina');
					await cache.put(url(f), r);
				}));
				const again = await latest();
				if (!again || again.build !== v.build) throw new Error('version.json veranderde tijdens het downloaden');
				await cache.put(url('__mw/manifest'), json({ ...v, at: Date.now() }));
			} catch (e) {
				await caches.delete(name);
				throw e;
			}
		})().finally(() => downloads.delete(v.build));
		downloads.set(v.build, run);
	}
	return downloads.get(v.build);
}

// From now on `s` is served; the other shells go (not one being downloaded).
async function use(s) {
	current = s;
	await (await caches.open(META)).put(url('__mw/huidig'), json({ build: s.build }));
	for (const name of await caches.keys()) {
		if (name.startsWith(SHELL) && name !== SHELL + s.build && !downloads.has(name.slice(SHELL.length))) await caches.delete(name);
	}
}

// The shell in use (after a restart of this worker: the one the last start chose).
async function inUse() {
	if (current) return current;
	const r = await (await caches.open(META)).match(url('__mw/huidig'));
	const build = r ? (await r.json()).build : null;
	current = (build && (await shell(build))) || (await newest());
	return current;
}

// A start (the app's page): which build to serve. The network's, when it says so in time and that build is (or
// gets) complete in time; else the newest complete one here. `later` gets the work that goes on afterwards.
let lastStart = null;   // the last start's version check (`staat`): { ms, answer: 'build' | 'none' | 'late' }

async function choose(later) {
	const t0 = Date.now();
	const check = latest();
	const quick = await Promise.race([check, sleep(VERSION_WAIT_MS).then(() => undefined)]);
	lastStart = { ms: Date.now() - t0, answer: quick ? 'build' : quick === null ? 'none' : 'late' };
	if (quick) {
		if (current && current.build === quick.build) return current;
		const have = await shell(quick.build);
		if (have) return have;
		const dl = download(quick);
		later.push(dl);
		if (await Promise.race([dl.then(() => true, () => false), sleep(SHELL_WAIT_MS).then(() => false)])) return shell(quick.build);
	} else if (quick === undefined) {
		// A slow network: a new build is downloaded in the background, for the next start.
		later.push(check.then((v) => v && shell(v.build).then((have) => have || download(v))));
	}
	return newest();
}

// Responses from a cache carry the headers the page needs to be cross-origin isolated (SharedArrayBuffer); the
// server's are kept with the response, this only guards against a cache filled without them.
function isolated(r) {
	if (r.headers.get('Cross-Origin-Embedder-Policy')) return r;
	const h = new Headers(r.headers);
	for (const [k, v] of Object.entries(ISOLATION)) h.set(k, v);
	return new Response(r.body, { status: r.status, statusText: r.statusText, headers: h });
}

async function page(req, later) {
	const s = await choose(later);
	if (s) {
		if (s !== current) await use(s);
		const r = await (await caches.open(SHELL + s.build)).match(url('./'));
		if (r) return isolated(r);
	}
	return fetch(req);
}

async function shellFile(req, rel) {
	const s = await inUse();
	if (s && s.files.has(rel)) {
		const r = await (await caches.open(SHELL + s.build)).match(url(rel));
		if (r) return isolated(r);
	}
	return fetch(req);
}

// --------------------------------------------------------------------------------------------- the songs' files

function offline() {
	return new Response('', { status: 503, statusText: 'Offline', headers: { [OFFLINE]: '1', ...ISOLATION } });
}

const unreachable = (r) => r.status === 502 || r.status === 503 || r.status === 504;

// What is kept: url → { b: bytes, t: last use (ms) }. In memory, written to META (debounced) and checked against
// the cache once per life of this worker (an entry without a file goes; a file without an entry too).
let meta = null;
let loading = null;
let saving = null;

// Loaded (and checked) once: every write waits for it, so the check never meets a file being kept.
function dataMeta() {
	loading = loading || load();
	return loading;
}

async function load() {
	const r = await (await caches.open(META)).match(url('__mw/data'));
	const m = r ? await r.json() : { files: {} };
	const cache = await caches.open(DATA);
	const there = new Set((await cache.keys()).map((k) => k.url));
	for (const u of Object.keys(m.files)) if (!there.has(u)) delete m.files[u];
	for (const u of there) if (!m.files[u]) await cache.delete(u);
	let cap = DATA_CAP;
	try {
		const est = await navigator.storage.estimate();
		if (est.quota) cap = Math.min(cap, est.quota / 2);
	} catch (e) { /* the default */ }
	meta = { files: m.files, cap };
	return meta;
}

function save() {
	if (!saving) {
		saving = sleep(1000).then(async () => {
			saving = null;
			await (await caches.open(META)).put(url('__mw/data'), json({ files: meta.files }));
		});
	}
	return saving;
}

// A song's files go together: data/<dir>/nummers/<song folder>/… (package.rs's layout); other files on their own
// folder's (data/<dir>/pakket.json: data/<dir>); a shared file (data/a/…, of any number of songs) on its own.
function group(u) {
	const rel = new URL(u).pathname.slice(BASE.length);
	if (rel.startsWith(SHARED)) return rel;
	const parts = rel.split('/');
	return parts.slice(0, Math.min(parts.length - 1, 4)).join('/');
}

// Makes room for `bytes` more: whole songs, the one used longest ago first, never `keep`'s. False when even that
// is not enough.
async function room(m, bytes, keep) {
	let total = Object.values(m.files).reduce((s, f) => s + f.b, 0);
	if (total + bytes <= m.cap) return true;
	const groups = new Map();
	for (const [u, f] of Object.entries(m.files)) {
		const g = group(u);
		if (g === keep) continue;
		const e = groups.get(g) || { t: 0, urls: [] };
		e.t = Math.max(e.t, f.t);
		e.urls.push(u);
		groups.set(g, e);
	}
	const cache = await caches.open(DATA);
	for (const [, e] of [...groups].sort((a, b) => a[1].t - b[1].t)) {
		if (total + bytes <= m.cap) break;
		for (const u of e.urls) {
			total -= m.files[u].b;
			delete m.files[u];
			await cache.delete(u);
		}
	}
	return total + bytes <= m.cap;
}

async function keep(u, r) {
	const m = await dataMeta();
	let size = Number(r.headers.get('Content-Length'));
	if (!size || r.headers.get('Content-Encoding')) {
		// Compressed by the proxy (JSON) or without a length: the body as it is kept.
		const b = await r.blob();
		size = b.size;
		r = new Response(b, { status: r.status, statusText: r.statusText, headers: r.headers });
	}
	if (!(await room(m, size, group(u)))) return;
	try {
		await (await caches.open(DATA)).put(u, r);
	} catch (e) {
		return; // the browser's quota: not kept
	}
	m.files[u] = { b: size, t: Date.now() };
	await save();
}

async function dataFile(req, later) {
	const hit = await (await caches.open(DATA)).match(req.url);
	if (hit) {
		later.push(dataMeta().then((m) => {
			if (m.files[req.url]) {
				m.files[req.url].t = Date.now();
				return save();
			}
		}));
		return hit;
	}
	let r;
	try {
		r = await fetch(req);
	} catch (e) {
		return offline();
	}
	if (unreachable(r)) return offline();
	if (r.status === 200 && r.type === 'basic' && !r.redirected) later.push(keep(req.url, r.clone()));
	return r;
}

// A path segment as data.rs `encode_segment` writes it (RFC 3986's unreserved characters stay): the same URL, so
// the same cache entry, as the page asks for.
const enc = (s) => encodeURIComponent(s).replace(/[!'()*]/g, (c) => '%' + c.charCodeAt(0).toString(16).toUpperCase());

// The URL of `rel`, named in a file of folder `folder` of the package in data/<dir>/ (as data.rs `locate` and
// `IndexShow::url`): relative to `folder`, `..` resolved; one that starts with / is relative to data/ (the shared
// audio, /a/<key>.opus); one that leaves the package is under data/, never above it.
function fileUrl(dir, folder, rel) {
	const root = rel.startsWith('/');
	const out = [];
	let above = root;
	for (const s of [...(root ? [] : folder.split('/')), ...rel.split('/')]) {
		if (s === '' || s === '.') continue;
		if (s === '..') { if (!out.length) above = true; else out.pop(); continue; }
		out.push(s);
	}
	return url(['data', ...(above ? [] : [dir]), ...out].map(enc).join('/'));
}

const folderOf = (p) => (p.includes('/') ? p.slice(0, p.lastIndexOf('/')) : '');

// A package file's JSON: from the cache, else the network (then kept: a package's files never change); {} when the
// server does not have it (404: names nothing), null when it cannot be read.
async function packageJson(u) {
	try {
		let r = await (await caches.open(DATA)).match(u);
		if (!r) {
			r = await fetch(new Request(u, { credentials: 'same-origin' }));
			if (r.status === 404 && !r.redirected) return {};
			if (r.status !== 200 || r.type !== 'basic' || r.redirected) return null;
			await keep(u, r.clone());
		}
		return await r.json();
	} catch (e) {
		return null;
	}
}

// Every file the songs of `index` name (their song files, manifests, audio and stems), or null when one song's
// files could not be read (then nothing shared goes).
async function references(index) {
	const refs = new Set();
	for (const show of index.shows || []) {
		for (const song of show.songs || []) {
			const songUrl = fileUrl(show.dir, '', song.path);
			refs.add(songUrl);
			const p = await packageJson(songUrl);
			if (!p) return null;
			const folder = folderOf(song.path);
			if (p.audio && typeof p.audio.path === 'string') refs.add(fileUrl(show.dir, folder, p.audio.path));
			const a = p.analysis;
			if (!a || typeof a.folder !== 'string' || typeof a.cache_key !== 'string') continue;
			const mPath = `${folder ? folder + '/' : ''}${a.folder}/${a.cache_key}/manifest.json`;
			const mUrl = fileUrl(show.dir, '', mPath);
			refs.add(mUrl);
			const m = await packageJson(mUrl);
			if (!m) return null;
			for (const s of m.stems || []) {
				if (s && typeof s.path === 'string') refs.add(fileUrl(show.dir, folderOf(mPath), s.path));
			}
		}
	}
	return refs;
}

const shared = (u) => new URL(u).pathname.slice(BASE.length).startsWith(SHARED);

// Files of packages that are no longer listed go, and the shared files no song of it names any more (a fresh
// index.json).
async function prune(index) {
	const dirs = new Set((index.shows || []).map((s) => s.dir));
	const m = await dataMeta();
	const refs = Object.keys(m.files).some(shared) ? await references(index) : null;
	const cache = await caches.open(DATA);
	let gone = 0;
	for (const u of Object.keys(m.files)) {
		const dir = new URL(u).pathname.slice(BASE.length).split('/')[1];
		if (shared(u) ? refs && !refs.has(u) : !dirs.has(dir)) {
			delete m.files[u];
			await cache.delete(u);
			gone++;
		}
	}
	if (gone) await save();
}

// Keeps a fresh index.json (`r`, not used afterwards); with `pruning`, the files of packages it no longer lists go.
async function keepIndex(r, pruning = true) {
	if (r.status !== 200 || r.type !== 'basic' || r.redirected) return;
	await (await caches.open(META)).put(url(INDEX), r.clone());
	if (pruning) await prune(await r.json());
}

// The network's index.json when it answers within INDEX_WAIT_MS (kept; it prunes), else the last copy. An answer
// that comes after the copy was served is kept for the next time but prunes nothing: the page got the copy and
// loads that package's files (review of 0.7.0, web #2c).
async function indexFile(req, later) {
	const net = fetch(req);
	const r = await Promise.race([net.catch(() => null), sleep(INDEX_WAIT_MS).then(() => undefined)]);
	if (r && !unreachable(r)) {
		later.push(keepIndex(r.clone()));
		return r;
	}
	const cached = await (await caches.open(META)).match(url(INDEX));
	if (cached) {
		if (r === undefined) later.push(net.then((late) => keepIndex(late, false), () => null));
		return cached;
	}
	const late = r === undefined ? await net.catch(() => null) : r;
	if (late && !unreachable(late)) {
		later.push(keepIndex(late.clone()));
		return late;
	}
	return offline();
}

// ------------------------------------------------------------------------------------------------------- events

self.addEventListener('install', (event) => {
	self.skipWaiting();
	// The shell right away (the page that registers this worker has just loaded it: mostly answered by the HTTP
	// cache). A failure is no failure of the install: the next start tries again.
	event.waitUntil((async () => {
		// The page's own index.json came before this worker: kept now, so the next start without a network has it.
		await fetch(url(INDEX), { credentials: 'same-origin' }).then(keepIndex).catch(() => {});
		const v = await latest();
		if (!v) return;
		const s = (await shell(v.build)) || (await download(v), await shell(v.build));
		// The first install: this build is the one in use (later ones are chosen by a start).
		const huidig = await (await caches.open(META)).match(url('__mw/huidig'));
		if (s && !huidig) await use(s);
	})().catch(() => {}));
});

self.addEventListener('activate', (event) => {
	event.waitUntil(self.clients.claim());
});

self.addEventListener('fetch', (event) => {
	const req = event.request;
	if (req.method !== 'GET' || req.headers.has('Range')) return;
	const u = new URL(req.url);
	if (u.origin !== SCOPE.origin || !u.pathname.startsWith(BASE)) return;
	let rel;
	try {
		rel = decodeURIComponent(u.pathname.slice(BASE.length));
	} catch (e) {
		return;
	}
	let res;
	const later = [];
	if (rel === '' && req.mode === 'navigate') res = page(req, later);
	else if (rel === INDEX) res = indexFile(req, later);
	else if (rel.startsWith('data/')) res = dataFile(req, later);
	else if (/^[^/]+\.[^/]+$/.test(rel) || rel.startsWith('help/')) res = shellFile(req, rel);
	else return;
	res = res.catch(() => fetch(req));
	event.respondWith(res);
	// The work that goes on after the answer (a download, keeping a file, the last use) keeps this worker alive.
	event.waitUntil(res.then(async () => {
		while (later.length) await Promise.allSettled(later.splice(0));
	}, () => {}));
});

// From the page (main.js): `staat` = what is kept (the tests, the debug overlay); `vergeet` = drop the songs' files
// and index.json (logged out, or no access any more: review fix 19; the app shell stays, it holds no band data).
self.addEventListener('message', (event) => {
	const m = event.data || {};
	const port = event.ports && event.ports[0];
	if (m.t === 'vergeet') {
		event.waitUntil((async () => {
			const d = await dataMeta();
			d.files = {};
			await caches.delete(DATA);
			const c = await caches.open(META);
			await c.delete(url(INDEX));
			await c.delete(url('__mw/data'));
			if (port) port.postMessage({ ok: true });
		})());
	} else if (m.t === 'staat' && port) {
		event.waitUntil((async () => {
			const s = await inUse();
			const d = await dataMeta();
			const shells = (await caches.keys()).filter((n) => n.startsWith(SHELL));
			port.postMessage({
				build: s ? s.build : null, shellFiles: s ? s.files.size : 0, shells, downloading: [...downloads.keys()], lastStart,
				data: Object.entries(d.files).map(([u, f]) => ({ url: u, bytes: f.b, used: f.t })),
				bytes: Object.values(d.files).reduce((t, f) => t + f.b, 0), cap: d.cap,
			});
		})());
	}
});
