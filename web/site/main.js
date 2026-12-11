// Maatwerk in the browser (W3a): bootstrap. Loads the wasm module (mw_web.js, wasm-bindgen); its start function
// does the rest (crates/mw-web: the UI on #mw-canvas, the engine worker, the song loader).
//   ?debug=1   overlay with the engine's measurements (underruns, worker load, ring fill) and load times, and a
//              button "Metingen doorsturen" that POSTs them (the whole session) to /report
//   ?auto=1    headless self-test (web/run-headless.py, web/run-chromium.py): the app driven through its
//              controller (loop, seek, speed, pitch, click, mute/solo, EQ, song switch); POST /report and /shot
//   ?ring=N    target fill of the audio ring in frames (default 2048)
//   ?show=ID   the show to open (default: the first in data/index.json)
'use strict';

const q = new URLSearchParams(location.search);

// Start-up steps and a heartbeat to the server (POST /log → steps.jsonl; web/serve.py prints the steps). The laptop
// test's Firefox hang stopped the page's JS altogether, without an error: the last step and the last heartbeat
// told where (the audio start, DESIGN "After the laptop test"). sendBeacon: no response to wait for, also while the
// page goes away. On while testing (localhost, the ssh tunnel to web/serve.py) and with ?debug=1; elsewhere off.
const sid = Math.random().toString(36).slice(2, 7);
const t0 = performance.now();
const logSteps = (q.has('debug') && q.get('debug') !== '0') || ['localhost', '127.0.0.1'].includes(location.hostname);
function step(name, detail) {
	if (!logSteps) return;
	try {
		navigator.sendBeacon('log', JSON.stringify({ sid, ms: Math.round(performance.now() - t0), step: name, detail: detail ?? null }));
	} catch (e) { /* never break the page for a log line */ }
}
window.__mwStep = step;
step('start', navigator.userAgent);
const loading = document.getElementById('mw-loading');

if (q.has('debug') && q.get('debug') !== '0') document.getElementById('mw-debug').style.display = 'block';

// The self-test takes screenshots of the canvas (toDataURL), which WebGL only allows when the drawing buffer is
// kept between frames, and measures the frame pacing (requestAnimationFrame timestamps in window.__mwFrames,
// taken and cleared by the self-test). Only in auto mode: it costs a little speed.
if (q.has('auto')) {
	window.__mwFrames = [];
	const frame = (t) => { if (window.__mwFrames.length < 100000) window.__mwFrames.push(t); requestAnimationFrame(frame); };
	requestAnimationFrame(frame);
	const getContext = HTMLCanvasElement.prototype.getContext;
	HTMLCanvasElement.prototype.getContext = function (type, opts) {
		if (String(type).startsWith('webgl')) opts = Object.assign({}, opts, { preserveDrawingBuffer: true });
		return getContext.call(this, type, opts);
	};
}

function fail(msg) {
	loading.className = 'error';
	loading.textContent = 'Maatwerk kon niet starten: ' + msg;
}

// Watchdog (laptop test W3a: Firefox once showed the first screen and then reacted to no click or key, also after
// a reload, until the browser was restarted). Every click on the canvas reaches egui as a press (mw_presses; the UI
// also draws a few passes a second while idle, so a pass alone proves little); when one does not arrive within
// FREEZE_MS while the page is visible, or the wasm panics (window.__mwCrash, called
// by the Rust panic hook), the page says so instead of standing still and POSTs what it knows to /report once.
const FREEZE_MS = 2500;
const errors = [];   // the last JS errors (window 'error', 'unhandledrejection')
let wasm = null, crashed = false, lastRaf = 0, rafs = 0, contextLost = false;
const started = performance.now();
addEventListener('error', (e) => { errors.push(String(e.message || e)); errors.splice(0, errors.length - 10); });
addEventListener('unhandledrejection', (e) => { errors.push('rejection: ' + String(e.reason)); errors.splice(0, errors.length - 10); });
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
	fetch('report', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(report) })
		.catch(() => {});
	const box = document.createElement('div');
	box.id = 'mw-crash';
	const p = (t) => { const e = document.createElement('p'); e.textContent = t; box.append(e); return e; };
	p(kind === 'panic' ? 'Maatwerk is vastgelopen door een fout.' : 'Maatwerk reageert niet meer.');
	p('Herlaad de pagina. Blijft het hangen, sluit dan de browser helemaal af (alle vensters) en open hem opnieuw: '
		+ 'je secties, loops en notities zijn bewaard.');
	p('Wat er misliep is doorgestuurd.').className = 'small';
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
	if (logSteps) setInterval(() => step('hartslag', { frames: wasm.mw_frames(), presses: wasm.mw_presses(), visible: document.visibilityState,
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

if (!crossOriginIsolated) {
	fail('de server stuurt geen COOP/COEP-headers (start web/serve.py).');
} else {
	import('./mw_web.js')
		.then((m) => { wasm = m; step('wasm geladen'); return m.default(); })
		.then(watch)
		.catch((e) => fail(String(e)));
}
