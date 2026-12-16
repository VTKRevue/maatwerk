// Maatwerk in the browser (W3a): bootstrap. Loads the wasm module (mw_web.js, wasm-bindgen); its start function
// does the rest (crates/mw-web: the UI on #mw-canvas, the engine worker, the song loader).
//   ?debug=1   overlay with the engine's measurements (underruns, worker load, ring fill) and load times, and a
//              button "Metingen doorsturen" that POSTs them (the whole session) to /report
//   ?auto=1    headless self-test (web/run-headless.py, web/run-chromium.py): the app driven through its
//              controller (loop, seek, speed, pitch, click, mute/solo, EQ, song switch); POST /report and /shot.
//              Only on localhost / 127.0.0.1 (it clears the page's stored copies): elsewhere ignored
//   ?ring=N    target fill of the audio ring in frames (default 2048)
//   ?show=ID   the show to open (default: the first in data/index.json)
//   ?sw=0      no service worker (web extras phase F: sw.js keeps the app and the songs you opened for offline use;
//              see `offline` below): this page does not register it and removes one registered before (gone from
//              the next load on: this load may already have come from it)
// One Maatwerk tab per browser is active (see `claim` below).
'use strict';

const q = new URLSearchParams(location.search);

// Start-up steps and a heartbeat to the server (POST /log → steps.jsonl; web/serve.py prints the steps). The laptop
// test's Firefox hang stopped the page's JS altogether, without an error: the last step and the last heartbeat
// told where (the audio start, DESIGN "After the laptop test"). sendBeacon: no response to wait for, also while the
// page goes away. On while testing (localhost, the ssh tunnel to web/serve.py) and with ?debug=1; elsewhere off.
const sid = Math.random().toString(36).slice(2, 7);
const t0 = performance.now();
const local = ['localhost', '127.0.0.1'].includes(location.hostname);
const logSteps = (q.has('debug') && q.get('debug') !== '0') || local;
const auto = local && q.has('auto') && q.get('auto') !== '0';
function beaconStep(name, detail) {
	if (!logSteps) return;
	try {
		navigator.sendBeacon('log', JSON.stringify({ sid, ms: Math.round(performance.now() - t0), step: name, detail: detail ?? null }));
	} catch (e) { /* never break the page for a log line */ }
}
// The wasm's steps (crates/mw-web step()): it keeps them in its log ring itself.
window.__mwStep = beaconStep;

// The log ring a problem report sends ("Probleem melden…", web extras phase C; crates/maatwerk diag): this page's
// steps, console.warn/error and uncaught errors, as "HH:MM:SS LEVEL js: text". Kept here until the wasm runs, then
// handed to it (mw_log). Nothing leaves the page unless the user sends a report.
const early = [];
let wasm = null;        // the module (set before it runs: stepping back calls mw_suspend)
let wasmReady = false;  // its start ran: mw_log takes lines
function jsLog(level, text) {
	const d = new Date();
	const p = (n) => String(n).padStart(2, '0');
	const line = `${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())} ${level} js: ${String(text).slice(0, 2000)}`;
	if (wasmReady && wasm.mw_log) {
		try { wasm.mw_log(line); } catch (e) { /* after a panic the module may refuse */ }
	} else {
		early.push(line);
		early.splice(0, early.length - 200);
	}
}
for (const [name, level] of [['warn', 'WARN'], ['error', 'ERROR']]) {
	const orig = console[name].bind(console);
	console[name] = (...args) => {
		try { jsLog(level, args.map((a) => (a instanceof Error ? a.message : typeof a === 'string' ? a : JSON.stringify(a))).join(' ')); } catch (e) { /* never */ }
		orig(...args);
	};
}
function step(name, detail) {
	beaconStep(name, detail);
	jsLog('INFO', 'stap: ' + name + (detail == null ? '' : ' ' + (typeof detail === 'string' ? detail : JSON.stringify(detail))));
}
step('start', navigator.userAgent);

// What kind of device this is (after 0.7.0, DESIGN "The web on phones, and memory"). One definition for the page and
// the wasm (crates/mw-web web/device.rs reads window.mwDevice): `phone` = a touch screen whose short side is under
// PHONE_MAX_SHORT_SIDE CSS px (a phone, not a tablet): the app's phone layout, and once per browser a toast that not
// everything is there (after 0.7.0, part 2; the app remembers it in localStorage mw-gsm-ok); `limitRam` = a phone or
// little memory (navigator.deviceMemory, Chromium only, rounded GB, at most 4): "RAM-gebruik beperken" on by default.
const PHONE_MAX_SHORT_SIDE = 600;
const phone = matchMedia('(pointer: coarse)').matches && Math.min(screen.width, screen.height) < PHONE_MAX_SHORT_SIDE;
const lowMemory = typeof navigator.deviceMemory === 'number' && navigator.deviceMemory <= 4;
const device = { phone, limitRam: phone || lowMemory };
window.mwDevice = device;
step('toestel', { ...device, lowMemory });
const loading = document.getElementById('mw-loading');

if (q.has('debug') && q.get('debug') !== '0') document.getElementById('mw-debug').style.display = 'block';

// The self-test takes screenshots of the canvas (toDataURL), which WebGL only allows when the drawing buffer is
// kept between frames, and measures the frame pacing (requestAnimationFrame timestamps in window.__mwFrames,
// taken and cleared by the self-test). Only in auto mode: it costs a little speed.
if (auto) {
	window.__mwFrames = [];
	const frame = (t) => { if (window.__mwFrames.length < 100000) window.__mwFrames.push(t); requestAnimationFrame(frame); };
	requestAnimationFrame(frame);
	const getContext = HTMLCanvasElement.prototype.getContext;
	HTMLCanvasElement.prototype.getContext = function (type, opts) {
		if (String(type).startsWith('webgl')) opts = Object.assign({}, opts, { preserveDrawingBuffer: true });
		return getContext.call(this, type, opts);
	};
}

// Downloads for the loader (crates/mw-web loader.rs; review of the web client: a stalled download left the loading
// screen up for good, an expired login showed "HTTP 401"). `as`: 'text' or 'bytes' (an ArrayBuffer). Fails when no
// byte arrives for STALL_MS, with a message for the user.
const STALL_MS = 30000;
const OFFLINE_TEXT = 'nog niet op dit toestel bewaard, en er is geen verbinding met de server. Probeer opnieuw zodra je '
	+ 'verbinding hebt.';
window.__mwFetch = async (url, as) => {
	const ctl = new AbortController();
	let timer = 0;
	const poke = () => { clearTimeout(timer); timer = setTimeout(() => ctl.abort(), STALL_MS); };
	poke();
	try {
		let r;
		try { r = await fetch(url, { signal: ctl.signal }); }
		catch (e) { throw new Error(ctl.signal.aborted ? `${url}: de server antwoordt niet` : `${url}: geen verbinding (${e.message || e})`); }
		const html = (r.headers.get('content-type') || '').startsWith('text/html');
		if (r.status === 401 || r.status === 403 || (r.redirected && html && !url.endsWith('.html'))) {
			throw new Error('Je bent niet meer ingelogd: herlaad de pagina.');
		}
		// sw.js: not kept on this device, and the server did not answer.
		if (r.headers.get('X-Maatwerk-Offline')) throw new Error(OFFLINE_TEXT);
		if (!r.ok) throw new Error(`${url}: ${r.status === 404 ? 'niet gevonden' : 'fout'} (HTTP ${r.status})`);
		const chunks = [];
		let total = 0;
		try {
			const reader = r.body.getReader();
			for (;;) {
				poke();
				const { done, value } = await reader.read();
				if (done) break;
				chunks.push(value);
				total += value.length;
			}
		} catch (e) {
			throw new Error(ctl.signal.aborted ? `${url}: de download staat stil (verbinding verloren?)` : `${url}: download afgebroken (${e.message || e})`);
		}
		const out = new Uint8Array(total);
		let at = 0;
		for (const c of chunks) { out.set(c, at); at += c.length; }
		return as === 'text' ? new TextDecoder().decode(out) : out.buffer;
	} finally {
		clearTimeout(timer);
	}
};

// A problem report's screenshot (crates/mw-web report.rs): RGBA pixels → a PNG data URL, encoded by the browser off
// the UI's wasm; halved when wider than 1920 px (a 2× screen: the size stays well under the server's 4 MB).
window.__mwPng = async (rgba, w, h) => {
	let c = new OffscreenCanvas(w, h);
	c.getContext('2d').putImageData(new ImageData(new Uint8ClampedArray(rgba.buffer, rgba.byteOffset, rgba.length), w, h), 0, 0);
	if (w > 1920) {
		const half = new OffscreenCanvas(Math.round(w / 2), Math.round(h / 2));
		const g = half.getContext('2d');
		g.imageSmoothingQuality = 'high';
		g.drawImage(c, 0, 0, half.width, half.height);
		c = half;
	}
	const blob = await c.convertToBlob({ type: 'image/png' });
	return await new Promise((resolve, reject) => {
		const r = new FileReader();
		r.onload = () => resolve(r.result);
		r.onerror = () => reject(r.error);
		r.readAsDataURL(blob);
	});
};

function fail(msg) {
	loading.className = 'error';
	loading.textContent = 'Maatwerk kon niet starten: ' + msg;
}

// What this browser needs (review of the web client: an older browser failed later with a developer's message, or
// per track with "decoderen mislukt"): cross-origin isolation (SharedArrayBuffer between the page, the audio worker
// and the worklet), WebAssembly SIMD (the engine is built with it), AudioWorklet, and decoding Ogg Opus (the server
// converts every track to it). Resolves to a reason, or null when all is there.
const SIMD_PROBE = new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0, 1, 5, 1, 96, 0, 1, 123, 3, 2, 1, 0, 10, 10, 1, 8, 0, 65, 0, 253, 15, 253, 98, 11]);
const OPUS_PROBE = 'T2dnUwACAAAAAAAAAAAAAAAAAAAAAAIotXIBE09wdXNIZWFkAQE4AYC7AAAAAABPZ2dTAAAAAAAAAAAAAAAAAAABAAAASZW+VAEuT3B1c1RhZ3MGAAAAZmZtcGVnAQAAABQAAABlbmNvZGVyPUxhdmMgbGlib3B1c09nZ1MABPgEAAAAAAAAAAAAAAIAAADbWnPVAgcGCAvmOyOrYAgIrLMOxg==';
const RECENT = 'Gebruik een recente Firefox, Chrome of Edge (of Safari 17 of nieuwer).';
async function missing() {
	if (!crossOriginIsolated || typeof SharedArrayBuffer === 'undefined') {
		return local ? 'de server stuurt geen COOP/COEP-headers (start web/serve.py).'
			: 'deze browser (of de server) laat de nodige beveiliging niet toe. ' + RECENT;
	}
	if (typeof WebAssembly !== 'object' || !WebAssembly.validate(SIMD_PROBE)) return 'deze browser is te oud (geen WebAssembly SIMD). ' + RECENT;
	if (typeof AudioWorkletNode === 'undefined' || typeof OfflineAudioContext === 'undefined') return 'deze browser is te oud (geen AudioWorklet). ' + RECENT;
	if (!navigator.locks || typeof navigator.locks.request !== 'function') return 'deze browser is te oud (geen Web Locks). ' + RECENT;
	try {
		const bytes = Uint8Array.from(atob(OPUS_PROBE), (c) => c.charCodeAt(0));
		await new OfflineAudioContext(1, 128, 48000).decodeAudioData(bytes.buffer);
	} catch (e) {
		return 'deze browser kan het audioformaat (Opus) niet afspelen. ' + RECENT;
	}
	return null;
}

// Watchdog (laptop test W3a: Firefox once showed the first screen and then reacted to no click or key, also after
// a reload, until the browser was restarted). Every click on the canvas reaches egui as a press (mw_presses; the UI
// also draws a few passes a second while idle, so a pass alone proves little); when one does not arrive within
// FREEZE_MS while the page is visible, or the wasm panics (window.__mwCrash, called
// by the Rust panic hook), the page says so instead of standing still and POSTs what it knows to /report once.
const FREEZE_MS = 2500;
const errors = [];   // the last JS errors (window 'error', 'unhandledrejection')
let crashed = false, lastRaf = 0, rafs = 0, contextLost = false;
const started = performance.now();
addEventListener('error', (e) => { errors.push(String(e.message || e)); errors.splice(0, errors.length - 10); jsLog('ERROR', e.message || e); });
addEventListener('unhandledrejection', (e) => { errors.push('rejection: ' + String(e.reason)); errors.splice(0, errors.length - 10); jsLog('ERROR', 'rejection: ' + String(e.reason)); });
document.getElementById('mw-canvas').addEventListener('webglcontextlost', () => { contextLost = true; });

function crash(kind, detail) {
	if (crashed) return;
	crashed = true;
	const report = {
		kind: 'crash', what: kind, detail: String(detail), at: new Date().toISOString(),
		since_start_s: Math.round(performance.now() - started) / 1000, ua: navigator.userAgent,
		visible: document.visibilityState, focus: document.hasFocus(), frames: wasm ? wasm.mw_frames() : null,
		presses: wasm ? wasm.mw_presses() : null,
		dpr: devicePixelRatio, viewport: [innerWidth, innerHeight],
		raf_age_ms: lastRaf ? Math.round(performance.now() - lastRaf) : null, rafs, webgl_lost: contextLost,
		errors: errors.slice(),
	};
	console.error('Maatwerk watchdog:', report);
	step('watchdog: ' + kind, String(detail));
	const box = document.createElement('div');
	box.id = 'mw-crash';
	const p = (t) => { const e = document.createElement('p'); e.textContent = t; box.append(e); return e; };
	p({ panic: 'Maatwerk is vastgelopen door een fout.', engine: 'De audio-engine is vastgelopen: herlaad de pagina.' }[kind]
		|| 'Maatwerk reageert niet meer.');
	p('Herlaad de pagina. Blijft het hangen, sluit dan de browser helemaal af (alle vensters) en open hem opnieuw: '
		+ 'je secties, loops en notities zijn bewaard.');
	const sent = p('Wat er misliep wordt doorgestuurd…');
	sent.className = 'small';
	fetch('report', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(report) })
		.then((r) => { sent.textContent = r.ok ? 'Wat er misliep is doorgestuurd.' : 'Wat er misliep kon niet doorgestuurd worden.'; })
		.catch(() => { sent.textContent = 'Wat er misliep kon niet doorgestuurd worden.'; });
	const b = document.createElement('button');
	b.type = 'button';
	b.textContent = 'Herladen';
	b.onclick = () => location.reload();
	box.append(b);
	document.body.append(box);
}
window.__mwCrash = crash;

function watch() {
	step('watchdog');
	if (logSteps) setInterval(() => beaconStep('hartslag', { frames: wasm.mw_frames(), presses: wasm.mw_presses(), visible: document.visibilityState,
		raf_age_ms: Math.round(performance.now() - lastRaf) }), 2000);
	const frame = (t) => { lastRaf = t; rafs++; requestAnimationFrame(frame); };
	requestAnimationFrame(frame);
	// Only a click on the canvas: eframe answers every one with a pass, but a key only while the canvas has the
	// focus. Before the UI's first pass (the loading screen) nothing counts.
	const canvas = document.getElementById('mw-canvas');
	let pending = null; // the first unanswered click: { t, presses }
	addEventListener('pointerdown', (e) => {
		if (crashed || pending || e.target !== canvas || document.visibilityState !== 'visible') return;
		if (wasm.mw_frames() > 0) pending = { t: performance.now(), presses: wasm.mw_presses() };
	}, true);
	setInterval(() => {
		if (!pending || crashed) return;
		if (document.visibilityState !== 'visible' || wasm.mw_presses() !== pending.presses) { pending = null; return; }
		const waited = performance.now() - pending.t;
		if (waited > FREEZE_MS) crash('frozen', `klik ${Math.round(waited)} ms later nog niet bij de UI`);
	}, 500);
}

// One active Maatwerk tab per browser (web extras phase A, fix 1): two tabs share localStorage but each keeps its
// own song and sync state in memory, so they would overwrite each other's changes without a word. The active tab
// holds a Web Lock; another tab does not start the app but offers "Hier verder": that reloads it, and the reload
// asks the active tab to step back (it saves, stops playing, writes nothing more, releases the lock and says so; its
// own "Hier verder" reloads it and takes over again) and then starts. A tab that does not answer within TAKEOVER_MS
// loses the lock anyway (`steal`): it then stops without saving (the new tab may already run on the store). The
// active tab's id is in localStorage (OWNER_KEY, written when it gets the lock): the wasm checks it before every
// write, so a tab that lost the lock without hearing of it writes nothing (review fix 21).
const LOCK = 'maatwerk-actief';
const OWNER_KEY = 'maatwerk-tab';
const TAKEOVER_MS = 3000;
const TAKEOVER_FLAG = 'mw-overnemen'; // sessionStorage: the reload of "Hier verder" takes over at once
const tabs = typeof BroadcastChannel === 'function' ? new BroadcastChannel('maatwerk-tab') : null;
const tabId = crypto.randomUUID ? crypto.randomUUID() : sid + Date.now().toString(36);
window.__mwTab = tabId;
let active = false;     // this tab runs the app
let stopped = false;    // this tab stepped back for another one
let release = null;     // releases the held lock

// This tab holds the lock: it runs the app, and the store is its own.
function own() {
	active = true;
	try { localStorage.setItem(OWNER_KEY, tabId); } catch (e) { /* no localStorage: nothing is kept anyway */ }
}

// Asks for the lock: `how` = { ifAvailable: true } (now or not at all), { steal: true }, or { signal } (queued).
// Resolves true once held (false when not available). Losing it to a steal makes this tab step back.
function lock(how) {
	return new Promise((held) => {
		navigator.locks.request(LOCK, how, (l) => {
			if (!l) { held(false); return; }
			held(true);
			return new Promise((r) => { release = r; });
		}).catch(() => { held(false); if (active) stepBack(true); });
	});
}

if (tabs) tabs.onmessage = (e) => {
	if (e.data && e.data.t === 'overnemen' && active) stepBack(false);
};

// Logging out (web extras phase D; the wasm saved, sent what waited and stopped the sync): the lock is released
// before the page goes to the login page, so another tab can take over at once.
window.__mwLeave = () => {
	active = false;
	stopped = true;
	if (release) { release(); release = null; }
};

// The reload that takes over at once (`claim`).
function reloadToTakeOver() {
	sessionStorage.setItem(TAKEOVER_FLAG, '1');
	location.reload();
}

// For the bar of a server page or the help page that this tab opened (web/site/bar.js; DESIGN "Changes after 0.7.3:
// one top bar"): whether this tab runs the app (holds the lock and its UI has drawn). Only then that page's logo
// closes it to come back here; otherwise (stepped back, a start that stopped early) it follows its link.
window.__mwActive = () => {
	try { return active && wasmReady && wasm.mw_frames() > 0; } catch (e) { return false; }
};
// That bar asks for the report dialog (`soort` = "probleem" or "idee"): true when this tab opens it; that page then
// closes itself. Otherwise (false) it goes to `?melden=…` itself.
window.__mwMelden = (soort) => {
	if (!window.__mwActive()) return false;
	try { return wasm.mw_melden(String(soort)); } catch (e) { console.error('mw_melden', e); return false; }
};

// Another tab takes over: stop, write nothing more, release the lock, say so. `stolen`: the lock was taken without
// this tab releasing it, so nothing is saved either (the other tab may already run on the store).
function stepBack(stolen) {
	if (!active) return;
	active = false;
	stopped = true;
	step('ander tabblad neemt over', stolen ? 'vergrendeling afgenomen' : null);
	// Before the module ran there is nothing to stop: the start below sees `stopped` (review fix 29).
	try { if (wasmReady) wasm.mw_suspend(stolen); } catch (e) { console.error('mw_suspend', e); }
	if (release) { release(); release = null; }
	const box = document.createElement('div');
	box.id = 'mw-tab';
	const p = document.createElement('p');
	p.textContent = 'Maatwerk is verder gegaan in een ander tabblad.';
	const b = document.createElement('button');
	b.type = 'button';
	b.textContent = 'Hier verder';
	b.onclick = reloadToTakeOver;
	box.append(p, b);
	document.body.append(box);
	b.focus();
}

// The active tab is asked to step back; resolves once this tab holds the lock.
async function takeOver() {
	step('tabblad overnemen');
	if (tabs) tabs.postMessage({ t: 'overnemen' });
	const ctl = new AbortController();
	const queued = lock({ signal: ctl.signal });
	const late = new Promise((r) => setTimeout(() => r(false), TAKEOVER_MS));
	if (!(await Promise.race([queued, late]))) {
		ctl.abort();
		step('tabblad overnemen', 'het andere tabblad antwoordt niet: overgenomen');
		await lock({ steal: true });
	}
	own();
}

// Resolves when this tab may run the app. When another tab has it, "Hier verder" reloads this page and the reload
// takes over (so the app this tab starts is always of the build its page came with: review fix 30).
async function claim() {
	if (sessionStorage.getItem(TAKEOVER_FLAG)) {
		sessionStorage.removeItem(TAKEOVER_FLAG);
		await takeOver();
		return;
	}
	if (await lock({ ifAvailable: true })) {
		own();
		return;
	}
	step('al open in een ander tabblad');
	const p = document.createElement('div');
	p.textContent = 'Maatwerk is al open in een ander tabblad.';
	const b = document.createElement('button');
	b.type = 'button';
	b.textContent = 'Hier verder';
	b.onclick = () => { b.disabled = true; reloadToTakeOver(); };
	loading.replaceChildren(p, b);
	b.focus();
	await new Promise(() => {});
}

// Offline (web extras phase F): sw.js keeps the app's files of this build and the songs this browser opened, so the
// app starts without a network and plays what it played before (DESIGN "Web F offline"). It is registered once the
// app runs (its first download of the app's files is then answered by the HTTP cache). A song loaded before it
// controlled the page (the first visit) is kept the next time it is opened.
const swOn = 'serviceWorker' in navigator && q.get('sw') !== '0';
function offline() {
	if (!swOn) {
		if ('serviceWorker' in navigator) navigator.serviceWorker.getRegistrations().then((rs) => rs.forEach((r) => r.unregister()));
		return;
	}
	navigator.serviceWorker.register('sw.js').catch((e) => step('service worker', 'niet geregistreerd: ' + (e.message || e)));
}
// Ask sw.js: `staat` = what it keeps (the tests); `vergeet` = drop the songs' files and index.json (the wasm: logged
// out or no access any more, review fix 19).
window.__mwSw = (m) => new Promise((resolve, reject) => {
	const c = swOn && navigator.serviceWorker.controller;
	if (!c) { resolve(null); return; }
	const ch = new MessageChannel();
	const t = setTimeout(() => reject(new Error('sw.js antwoordt niet')), 10000);
	ch.port1.onmessage = (e) => { clearTimeout(t); resolve(e.data); };
	c.postMessage(m, [ch.port2]);
});

missing().then(async (why) => {
	if (why) { step('browser mist iets', why); fail(why); return; }
	await claim();
	return import('./mw_web.js')
		.then((m) => { wasm = m; step('wasm geladen'); return stopped ? null : m.default(); })
		.then((instance) => {
			// Another tab took over while the module was instantiated: its start (already running) stops.
			if (stopped) { if (instance) wasm.mw_suspend(true); return; }
			wasmReady = true;
			for (const line of early.splice(0)) wasm.mw_log(line);
			watch();
			offline();
		});
}).catch((e) => fail(String(e)));
