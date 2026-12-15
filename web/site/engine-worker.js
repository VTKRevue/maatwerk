// Maatwerk's audio engine in a Web Worker (W3a, DESIGN "W3a"; messages: docs/agents/web-3a.md).
// mw_web_engine.wasm (wasm32-wasip1) runs the desktop engine single-threaded (mw_audio::step::StepEngine) and writes
// the final stereo mix into a SharedArrayBuffer ring; output-worklet.js only copies the ring to the speakers.
//
// Ring: interleaved stereo f32, `cap` frames (a power of two ≥ 2 × the target fill), frame f at index 2 * (f & (cap-1)).
// ctrl (Int32Array over a SharedArrayBuffer of 64 bytes), indices below; W and R count frames and wrap at 2^32.
// The worker keeps W − R at the target fill (`ringFrames`); the worklet reads 128 frames per render quantum.
'use strict';

const B = 128;
const C = { W: 0, R: 1, UNDER: 2, PLAYING: 3, UNDER_ANY: 4, READS: 5, RUNNING: 6, TARGET: 7, MIN_FILL: 8 };
const CHUNK = 4096; // frames per conversion step of a decoded track (one pass over them ≈ 0.1 ms: a 5:35 track ≈ 0.6 s)
const ABI = 5;

let x = null, mem = null, ring = null, ctrl = null, cap = 0, target = 2048, rate = 48000;
let budgetMs = 4, loadBudgetMs = 10, playLoadBudgetMs = 8, pumpMs = 2, idlePumpMs = 10;
let probesOn = false; // command → heard latency probes (the page's ?debug=1)
// The engine stopped for good (the module did not start, or it trapped: a Rust panic aborts, and a trap inside
// `with()` leaves its RefCell borrowed, so every later call would trap again). One `{t:"error", kind:"fatal"}` went to
// the page; nothing runs any more.
let dead = false;
const early = [];      // messages before the module is ready
const jobs = [];       // decoded tracks waiting for conversion: { song, id, rate, frames, l, r }
let job = null;        // the track being converted: + pass, done, t0
const deferred = [];   // a `tracks` message waiting for the conversions before it, and the commands after it
const enc = new TextEncoder(), dec = new TextDecoder();

// Measurements (stats once per second).
let lastStats = 0, busy = 0, worstPump = 0, worstSlice = 0, maxGap = 0, lastPump = 0, pumps = 0, slices = 0;
const worstConv = { begin: 0, chunk: 0, mix: 0, finish: 0 };
let lastStatus = 0, playing = false, lit = false;
const probes = [];     // command → output latency probes
const lat = { mute: [], seek: [] };
let outEpoch = -1;     // the epoch RT outputs (last render report)

const now = () => performance.now();
const queued = () => (Atomics.load(ctrl, C.W) - Atomics.load(ctrl, C.R)) | 0;

// Lets go of a decoded track's samples at once (review fix A3): `ArrayBuffer.transfer(0)` detaches them, so their
// memory goes now instead of at the next garbage collection (a song switch decodes ≈ 130 MB of f32 per stem). Where
// the browser lacks it, only the references go. Never throws.
function free(t) {
	for (const a of [t.l, t.r]) {
		try {
			if (a && a.buffer.transfer && !a.buffer.detached) a.buffer.transfer(0);
		} catch (_) { /* the references still go */ }
	}
	t.l = t.r = null;
}

// ---- WASI (only what Rust's std and wasi-libc need here) ----

function wasi() {
	const view = () => new DataView(mem.buffer);
	let line = '';
	return {
		clock_time_get(id, _precision, out) {
			const ns = id === 0 ? (performance.timeOrigin + now()) * 1e6 : now() * 1e6;
			view().setBigUint64(out, BigInt(Math.round(ns)), true);
			return 0;
		},
		random_get(ptr, len) {
			const b = new Uint8Array(mem.buffer, ptr, len);
			for (let i = 0; i < len; i += 65536) crypto.getRandomValues(b.subarray(i, Math.min(len, i + 65536)));
			return 0;
		},
		fd_write(fd, iovs, n, nwritten) {
			const v = view();
			let total = 0;
			for (let i = 0; i < n; i++) {
				const p = v.getUint32(iovs + 8 * i, true), len = v.getUint32(iovs + 8 * i + 4, true);
				line += dec.decode(new Uint8Array(mem.buffer, p, len).slice());
				total += len;
			}
			let k;
			while ((k = line.indexOf('\n')) >= 0) {
				const text = line.slice(0, k);
				line = line.slice(k + 1);
				console.warn('[engine] ' + text);
				postMessage({ t: 'log', fd, text });
			}
			v.setUint32(nwritten, total, true);
			return 0;
		},
		environ_get: () => 0,
		environ_sizes_get(count, size) { const v = view(); v.setUint32(count, 0, true); v.setUint32(size, 0, true); return 0; },
		args_get: () => 0,
		args_sizes_get(count, size) { const v = view(); v.setUint32(count, 0, true); v.setUint32(size, 0, true); return 0; },
		fd_prestat_get: () => 8, // EBADF: no preopened directories
		fd_prestat_dir_name: () => 8,
		fd_close: () => 0, fd_fdstat_get: () => 0, fd_seek: () => 0, sched_yield: () => 0,
		proc_exit(code) { throw new Error('engine exit ' + code); },
	};
}

// ---- the ring (imports of the module) ----

const ringImports = {
	ring_queued: () => queued(),
	ring_room: () => { const q = queued(); return q >= target ? 0 : target - q; },
	ring_write(ptr, frames) {
		const w = Atomics.load(ctrl, C.W), off = w & (cap - 1);
		const src = new Float32Array(mem.buffer, ptr, 2 * frames), first = Math.min(frames, cap - off);
		ring.set(first === frames ? src : src.subarray(0, 2 * first), 2 * off);
		if (first < frames) ring.set(src.subarray(2 * first), 0);
		Atomics.store(ctrl, C.W, (w + frames) | 0);
	},
};

// ---- strings across the ABI ----

// An error the engine reported (an answer < 0): the engine itself is fine. Anything else thrown while calling it
// (a WebAssembly.RuntimeError: a trap; a JS error in this file) is fatal.
class EngineError extends Error {}

function put(s) {
	const b = enc.encode(s), p = x.mwe_inbox(b.length);
	new Uint8Array(mem.buffer, p, b.length).set(b);
	return b.length;
}
function out(n) { return dec.decode(new Uint8Array(mem.buffer, x.mwe_out_ptr(), n).slice()); }
function call(fn, json) {
	const n = fn(put(json));
	if (n < 0) throw new EngineError(out(-n));
	return n ? out(n) : '';
}

// ---- messages ----

onmessage = (ev) => {
	const m = ev.data;
	if (dead) return;
	if (m.t === 'init') { init(m).catch(die); return; }
	if (!x) { early.push(m); return; }
	try { handle(m); } catch (e) { die(e); }
};

async function init(m) {
	rate = m.rate;
	target = m.ringFrames || 2048;
	ring = new Float32Array(m.ring);
	ctrl = new Int32Array(m.ctrl);
	cap = ring.length / 2;
	if (cap & (cap - 1) || cap < 2 * target || target % B) throw new Error(`ring: ${cap} frames for a target of ${target} (power of two ≥ 2 × target, target a multiple of ${B})`);
	if (m.budgetMs) budgetMs = m.budgetMs;
	if (m.loadBudgetMs) loadBudgetMs = m.loadBudgetMs;
	if (m.playLoadBudgetMs) playLoadBudgetMs = m.playLoadBudgetMs;
	if (m.pumpMs !== undefined) pumpMs = m.pumpMs;
	if (m.idlePumpMs !== undefined) idlePumpMs = m.idlePumpMs;
	probesOn = !!m.probes;
	const bytes = m.wasm instanceof ArrayBuffer ? m.wasm : await (await fetch(m.wasm || new URL('mw_web_engine.wasm', self.location.href))).arrayBuffer();
	const module = await WebAssembly.compile(bytes);
	const imports = { wasi_snapshot_preview1: wasi(), mw: ringImports };
	for (const i of WebAssembly.Module.imports(module)) {
		imports[i.module] ??= {};
		imports[i.module][i.name] ??= () => 52; // ENOSYS
	}
	const inst = await WebAssembly.instantiate(module, imports);
	x = inst.exports;
	mem = x.memory;
	if (x._initialize) x._initialize();
	if (x.mwe_version() !== ABI) throw new Error(`engine ABI ${x.mwe_version()}, expected ${ABI}`);
	// Bungee once in a throwaway engine: Firefox compiles WebAssembly in tiers, the first real speed change would
	// otherwise pay for the slow tier (the ring is not running yet).
	const warmupMs = m.warmupSlices === 0 ? 0 : x.mwe_warmup(rate, m.warmupSlices || 48);
	x.mwe_init(rate, m.leadMs || 0);
	x.mwe_set_output_latency(m.outputLatency || 0);
	Atomics.store(ctrl, C.TARGET, target);
	Atomics.store(ctrl, C.MIN_FILL, 0x7fffffff);
	x.mwe_mix();
	Atomics.store(ctrl, C.RUNNING, 1);
	lastStats = now();
	postMessage({ t: 'ready', abi: ABI, rate, ringFrames: target, cap, warmupMs });
	for (const e of early.splice(0)) handle(e);
	pump();
}

function handle(m) {
	switch (m.t) {
		case 'pcm': {
			const frames = m.l.length;
			jobs.push({ song: m.song, id: m.id, rate: m.rate || rate, frames, l: m.l, r: m.r || m.l, shift: m.shift || 0, len: m.len ?? frames });
			break;
		}
		// `tracks` waits for the conversions before it (the song's PCM); a command waits only behind a waiting
		// `tracks` (it may be meant for that song: e.g. the seek to its saved position). Every other command acts
		// at once, also while the next song converts (Space during a song switch).
		// `addTracks` (web extras phase B: the original fetched when it is shown) waits like `tracks`.
		case 'tracks':
		case 'addTracks':
			if (job || jobs.length || deferred.length) deferred.push(m);
			else engineMsg(m);
			break;
		case 'cmd':
			if (deferred.length) deferred.push(m);
			else engineMsg(m);
			break;
		// A song request lets go of the open song first (after 0.7.0, R1): the PCM waiting or being converted and a
		// waiting `tracks`/`addTracks` go; commands that waited behind them act now; then the engine stops and drops
		// every store.
		case 'release': {
			for (const j of jobs.splice(0)) free(j);
			if (job) free(job);
			job = null;
			const cmds = deferred.splice(0).filter((d) => d.t === 'cmd');
			for (const c of cmds) engineMsg(c);
			x.mwe_release();
			render();
			postStatus(true);
			break;
		}
		case 'outputLatency': x.mwe_set_output_latency(m.s); break;
		case 'ringFrames': {
			const t = Math.max(B, Math.min(cap / 2, Math.round(m.frames / B) * B));
			target = t;
			Atomics.store(ctrl, C.TARGET, t);
			break;
		}
		default: postMessage({ t: 'error', kind: 'cmd', message: `onbekend bericht ${m.t}` });
	}
}

function engineMsg(m) {
	if (m.t === 'tracks') {
		const t0 = now();
		try {
			const r = JSON.parse(call(x.mwe_tracks, JSON.stringify({ song: m.song, tracks: m.tracks, moves: m.moves || [] })));
			postMessage({ t: 'loaded', song: m.song, ms: now() - t0, engineMs: r.ms, tracks: r.tracks });
		} catch (e) {
			if (!(e instanceof EngineError)) throw e;
			postMessage({ t: 'error', kind: 'tracks', song: m.song, message: `sporen van ${m.song}: ${e.message}` });
		}
	} else if (m.t === 'addTracks') {
		// Added to the playing song without stopping it; refused (another song by now, already there) → that add fails.
		const t0 = now();
		try {
			const r = JSON.parse(call(x.mwe_add_tracks, JSON.stringify({ song: m.song, tracks: m.tracks })));
			postMessage({ t: 'added', song: m.song, ms: now() - t0, tracks: r.tracks, ids: m.tracks.map((t) => t.id) });
		} catch (e) {
			if (!(e instanceof EngineError)) throw e;
			postMessage({ t: 'error', kind: 'add', song: m.song, ids: m.tracks.map((t) => t.id), message: e.message });
		}
	} else {
		// `json`: the command as serde JSON text (what Rust's serde_json::to_string gives).
		const w = Atomics.load(ctrl, C.W), q = queued();
		try {
			call(x.mwe_cmd, m.json);
		} catch (e) {
			// A command the engine does not understand is reported (the page logs it), not fatal; it fails no load.
			if (!(e instanceof EngineError)) throw e;
			postMessage({ t: 'error', kind: 'cmd', message: `${e.message}: ${String(m.json).slice(0, 200)}` });
			return;
		}
		if (probesOn) probe(JSON.parse(m.json), w, q);
	}
	// The new epoch's first slice right away (it follows the ring's old audio without a gap).
	render();
	postStatus(true);
}

// Latency probes: a mix change acts on the next block written (frame W at the command); a seek, loop or speed
// change on the first block of the new epoch. Both are heard when the ring's read position passes that frame,
// plus the output latency.
function probe(cmd, w, q) {
	const kind = typeof cmd === 'object' && cmd !== null ? Object.keys(cmd)[0] : cmd;
	const t = now();
	if (kind === 'SetMix') probes.push({ kind: 'mute', t, frame: w, est: q / rate * 1000 });
	else if (kind === 'Seek' || kind === 'SetLoop' || kind === 'SetSpeed') {
		const st = JSON.parse(statusJson().json);
		if (st.epoch !== outEpoch && st.transport === 'Playing') probes.push({ kind: 'seek', t, epoch: st.epoch, frame: null, est: q / rate * 1000 });
	}
}

function checkProbes(report) {
	const r = Atomics.load(ctrl, C.R);
	if (report) outEpoch = report[4];
	for (let i = probes.length - 1; i >= 0; i--) {
		const p = probes[i];
		if (p.frame === null && report && report[4] === p.epoch) p.frame = report[5] | 0;
		if (p.frame !== null && ((r - p.frame) | 0) >= 0) {
			lat[p.kind].push({ ms: now() - p.t, est: p.est });
			probes.splice(i, 1);
		} else if (now() - p.t > 5000) probes.splice(i, 1);
	}
}

// ---- the pump ----

function render() {
	const t0 = now();
	x.mwe_render(budgetMs);
	const rep = new Float64Array(mem.buffer, x.mwe_report_ptr(), 7).slice();
	slices += rep[1];
	worstSlice = Math.max(worstSlice, rep[3]);
	busy += now() - t0;
	checkProbes(rep);
	return rep;
}

function pump() {
	if (dead) return;
	const t0 = now();
	if (lastPump) maxGap = Math.max(maxGap, t0 - lastPump);
	lastPump = t0;
	let more = false;
	try {
		more = render()[2] > 0;
		if (job || jobs.length) convert(t0);
		else if (deferred.length) for (const m of deferred.splice(0)) engineMsg(m);
		postStatus(false);
		postSpectrum();
		if (now() - lastStats >= 1000) postStats();
	} catch (e) {
		if (!(e instanceof EngineError) || !job) { die(e); return; }
		// The engine refused the track being converted: that load fails, the ring keeps running.
		console.error(e);
		postMessage({ t: 'error', kind: 'load', song: job.song, id: job.id, message: e.message });
		free(job);
		job = null;
	}
	const dt = now() - t0;
	worstPump = Math.max(worstPump, dt);
	pumps++;
	// More to do: right away (a MessageChannel task is not clamped to 4 ms like a nested setTimeout); else soon.
	// Converting goes on right away too, also while a song plays (each pump renders first and converts within
	// its budget; W3a integration: Trage Wals loads while Rosanna plays stretched in ≈ 8 s instead of 11.5).
	// Otherwise every 2 ms while a song plays or loads, every 10 ms when idle (the ring still holds 2048+ frames).
	if (more || job || jobs.length) kick.port2.postMessage(0);
	else setTimeout(pump, playing || deferred.length ? pumpMs : idlePumpMs);
}
const kick = new MessageChannel();
kick.port1.onmessage = () => pump();

// Converts decoded tracks a chunk at a time (two passes: peak + envelope, then 16-bit), the ring topped up between
// chunks, so a song loading while another one plays never starves the output.
function convert(t0) {
	const t1 = now();
	// While a song plays, convert more gently (the pump's render comes first and the ring is topped up between
	// chunks; the conductor's lead of 250 ms covers a pump easily). W3a integration: 8 ms (was 4).
	const budget = playing ? Math.min(loadBudgetMs, playLoadBudgetMs) : loadBudgetMs;
	while (now() - t0 < budget) {
		if (!job) {
			job = jobs.shift();
			if (!job) break;
			// The mono sum for the analysis worker (W3b), gathered here outside the module's memory (which never
			// shrinks): the engine hands each pass-0 chunk's part over with its place; the rest is silence.
			Object.assign(job, { pass: 0, done: 0, t0: now(), mono: new Float32Array(job.len) });
			call(x.mwe_pcm_begin, JSON.stringify({ song: job.song, id: job.id, rate: job.rate, frames: job.frames, shift: job.shift, len: job.len }));
			worstConv.begin = Math.max(worstConv.begin, now() - job.t0);
		}
		const n = Math.min(CHUNK, job.frames - job.done);
		const tc = now();
		if (n > 0) {
			const p = x.mwe_scratch(n), f = new Float32Array(mem.buffer, p, 2 * n);
			f.set(job.l.subarray(job.done, job.done + n), 0);
			f.set(job.r.subarray(job.done, job.done + n), n);
			const e = x.mwe_pcm_chunk(n, job.pass);
			if (e < 0) throw new EngineError(out(-e));
			if (job.pass === 0) {
				const k = x.mwe_mono_len();
				if (k > 0) job.mono.set(new Float32Array(mem.buffer, x.mwe_mono_ptr(), k), x.mwe_mono_at());
			}
			job.done += n;
		}
		const tm = now();
		worstConv.chunk = Math.max(worstConv.chunk, tm - tc);
		x.mwe_mix();
		worstConv.mix = Math.max(worstConv.mix, now() - tm);
		if (job.done >= job.frames) {
			if (job.pass === 0) { job.pass = 1; job.done = 0; continue; }
			const tf = now();
			const len = x.mwe_pcm_finish();
			worstConv.finish = Math.max(worstConv.finish, now() - tf);
			if (len < 0) throw new EngineError(out(-len));
			const env = new Float32Array(mem.buffer, x.mwe_floats_ptr(), len).slice();
			postMessage({ t: 'env', song: job.song, id: job.id, frames: job.frames, env, ms: now() - job.t0 }, [env.buffer]);
			// The mono sum for the analysis worker of the spectrum above the piano (W3b; the page passes it on).
			if (job.mono.length > 0) postMessage({ t: 'mono', song: job.song, id: job.id, rate, data: job.mono }, [job.mono.buffer]);
			free(job);
			job = null;
			if (!jobs.length) { for (const m of deferred.splice(0)) engineMsg(m); break; }
		}
	}
	busy += now() - t1;
}

function statusJson() {
	const n = x.mwe_status();
	return { json: out(n & 0x1fffffff), playing: (n & (1 << 30)) !== 0, lit: (n & (1 << 29)) !== 0 };
}

function postStatus(force) {
	const t = now();
	// ≈ 30/s while playing (the page extrapolates the playhead between reports) and while the meters still fall
	// after a pause (at 4/s they fell in visible steps, laptop test W3a); 4/s when idle and dark.
	if (!force && t - lastStatus < (playing || lit ? 33 : 250)) return;
	const s = statusJson();
	if (s.playing !== playing) Atomics.store(ctrl, C.PLAYING, s.playing ? 1 : 0);
	playing = s.playing;
	lit = s.lit;
	lastStatus = t;
	// `s`: the status as serde JSON text; `at`: ms since the Unix epoch (timeOrigin + now), comparable across the
	// worker and the page.
	postMessage({ t: 'status', s: s.json, at: performance.timeOrigin + t });
}

function postSpectrum() {
	const n = x.mwe_spectrum();
	if (n > 0) postMessage({ t: 'spectrum', f: out(n) }); // serde JSON text
}

function postStats() {
	const t = now(), span = t - lastStats;
	const min = Atomics.exchange(ctrl, C.MIN_FILL, 0x7fffffff);
	const eng = JSON.parse(out(x.mwe_stats()));
	const last = (a) => (a.length ? a[a.length - 1] : null);
	postMessage({
		t: 'stats',
		underruns: Atomics.load(ctrl, C.UNDER),
		underrunsAny: Atomics.load(ctrl, C.UNDER_ANY),
		busyPct: 100 * busy / span,
		worstMs: worstPump,
		worstSliceMs: worstSlice,
		minFillMs: min === 0x7fffffff ? null : min / rate * 1000,
		maxGapMs: maxGap,
		pumps, slices,
		ringFrames: target,
		engineXruns: eng.engineXruns,
		heldMB: eng.heldBytes / 1048576,
		wasmMB: mem.buffer.byteLength / 1048576,
		muteMs: last(lat.mute), seekMs: last(lat.seek),
		latencies: { mute: lat.mute.splice(0), seek: lat.seek.splice(0) },
		worstConv: { ...worstConv },
	});
	Object.assign(worstConv, { begin: 0, chunk: 0, mix: 0, finish: 0 });
	busy = 0; worstPump = 0; worstSlice = 0; maxGap = 0; pumps = 0; slices = 0;
	lastStats = t;
}

// The engine stops for good: one message to the page (the stack only on the console), the pump stops, the worklet
// plays silence (the ring runs dry).
function die(e) {
	if (dead) return;
	dead = true;
	console.error('engine stopped:', e);
	if (ctrl) Atomics.store(ctrl, C.RUNNING, 0);
	jobs.length = 0; deferred.length = 0; early.length = 0; job = null;
	postMessage({ t: 'error', kind: 'fatal', message: String(e && e.message || e) });
}
