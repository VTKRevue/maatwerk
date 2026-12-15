// W3a engine test page (agent B): Rosanna's stems through engine-worker.js + output-worklet.js, a scripted minute
// of commands (mute, seek, speed, pitch, loop with count-in, click, band solo, spectrum, scrub, a song switch while
// playing), then a JSON report (underruns, worker load, ring fill, latencies) to POST /report.
// Needs stems/{drums,bass,other,vocals}.flac and beats.json next to this page; `?stems=` names other stem files (0.7:
// `?stems=vocals,drums,bass,guitar,piano,other,vocals_dry&tracks=12` for a six-stem song with its variants).
'use strict';

const P = new URLSearchParams(location.search);
const AUTO = P.has('auto'), NT = +(P.get('tracks') || 4), RING = +(P.get('ring') || 2048), SECS = +(P.get('secs') || 60);
const STEMS = (P.get('stems') || 'drums,bass,other,vocals').split(',');
const IDS = Array.from({ length: NT }, (_, k) => STEMS[k % STEMS.length] + (k >= STEMS.length ? '-' + (1 + Math.floor(k / STEMS.length)) : ''));
const $ = (id) => document.getElementById(id);
const log = (s) => { $('log').textContent += s + '\n'; };
const report = { ua: navigator.userAgent, tracks: NT, ring: RING, secs: SECS, load: {}, events: [], stats: [], errors: [], logs: [] };

let worker, ctx, ctrl, t0 = 0, beats = [];
const SHIFT = () => Math.round(ctx.sampleRate / 100); // 10 ms alignment shift on the second track
const waiting = {};
const waitFor = (key) => new Promise((resolve) => { waiting[key] = resolve; });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const since = () => +((performance.now() - t0) / 1000).toFixed(2);

function onWorker(m) {
	switch (m.t) {
		case 'ready': report.warmupMs = m.warmupMs; waiting.ready && waiting.ready(m); break;
		case 'env': { const k = `env:${m.song}:${m.id}`; waiting[k] && waiting[k](m); break; }
		case 'loaded': waiting[`loaded:${m.song}`] && waiting[`loaded:${m.song}`](m); break;
		case 'status': report.lastStatus = JSON.parse(m.s); break;
		case 'spectrum': report.spectrumFrames = (report.spectrumFrames || 0) + 1; break;
		case 'stats': {
			report.stats.push({ at: since(), ...m });
			$('state').textContent = `${since()} s: ${m.underruns} haperingen, worker ${m.busyPct.toFixed(1)} %, ` +
				`langste pomp ${m.worstMs.toFixed(1)} ms, buffer min ${m.minFillMs === null ? '–' : m.minFillMs.toFixed(0)} ms`;
			break;
		}
		case 'log': report.logs.push(m.text); log('engine: ' + m.text); break;
		case 'error': report.errors.push(m.message); log('FOUT: ' + m.message); break;
	}
}

function cmd(c) {
	worker.postMessage({ t: 'cmd', json: JSON.stringify(c) });
	report.events.push({ at: since(), cmd: typeof c === 'string' ? c : Object.keys(c)[0] });
}

function mix(muted) {
	return {
		SetMix: {
			tracks: IDS.map((id) => ({
				id, gain_db: muted.includes(id) ? null : -2, channel: 'stereo', visible: true,
				eq: { bypass: false, bands: id.startsWith('bass') ? [{ type: 'bell', freq: 100, gain: 3, q: 1 }] : [] },
			})),
			master_gain_db: NT > 4 ? -6 : -1,
			master_eq: { bypass: false, bands: [{ type: 'bell', freq: 1000, gain: -2, q: 0.7 }, { type: 'highshelf', freq: 8000, gain: 2 }] },
			piano_gain_db: -12,
		},
	};
}

async function decodeAll() {
	const t = performance.now();
	const bufs = await Promise.all(STEMS.map(async (n) => ctx.decodeAudioData(await (await fetch(`stems/${n}.flac`)).arrayBuffer())));
	return { bufs, ms: performance.now() - t };
}

// Posts the PCM of every track (the browser's decode at the context rate), waits for the envelopes.
async function sendPcm(song, bufs) {
	const t = performance.now();
	const envs = IDS.map((id, k) => {
		const b = bufs[k % STEMS.length];
		const l = b.getChannelData(0).slice(), r = (b.numberOfChannels > 1 ? b.getChannelData(1) : b.getChannelData(0)).slice();
		const p = waitFor(`env:${song}:${id}`);
		// Every track with its shift and the song's length (applied while converting; see setTracks).
		worker.postMessage({ t: 'pcm', song, id, rate: b.sampleRate, l, r, shift: k === 1 ? SHIFT() : 0, len: bufs[0].length }, [l.buffer, r.buffer]);
		return p;
	});
	const res = await Promise.all(envs);
	return { ms: performance.now() - t, perTrackMs: res.map((e) => +e.ms.toFixed(1)), envLen: res[0].env.length, frames: res[0].frames };
}

async function setTracks(song) {
	const p = waitFor(`loaded:${song}`);
	// One track with an alignment shift (10 ms), as session.rs would send it.
	worker.postMessage({ t: 'tracks', song, tracks: IDS.map((id, k) => ({ id, role: STEMS[k % STEMS.length], shift: k === 1 ? SHIFT() : 0 })) });
	const m = await p;
	return { ms: +m.ms.toFixed(1), engineMs: +m.engineMs.toFixed(1) };
}

async function run() {
	$('go').disabled = true;
	try {
		if (!crossOriginIsolated) throw new Error('geen cross-origin isolation (COOP/COEP)');
		ctx = new AudioContext({ latencyHint: 'interactive' });
		const rate = ctx.sampleRate;
		let cap = 8192;
		while (cap < 4 * RING) cap *= 2;
		const ringSab = new SharedArrayBuffer(8 * cap), ctrlSab = new SharedArrayBuffer(64);
		ctrl = new Int32Array(ctrlSab);
		worker = new Worker('engine-worker.js');
		worker.onmessage = (ev) => onWorker(ev.data);
		worker.onerror = (ev) => { report.errors.push('worker: ' + ev.message); log('FOUT worker: ' + ev.message); };
		const ready = waitFor('ready');
		worker.postMessage({ t: 'init', rate, ringFrames: RING, ring: ringSab, ctrl: ctrlSab, outputLatency: (ctx.outputLatency || 0) + (ctx.baseLatency || 0), probes: true });
		await ctx.audioWorklet.addModule('output-worklet.js');
		const node = new AudioWorkletNode(ctx, 'maatwerk-output', { numberOfInputs: 0, outputChannelCount: [2], processorOptions: { ring: ringSab, ctrl: ctrlSab } });
		node.connect(ctx.destination);
		await ctx.resume();
		await ready;
		Object.assign(report, { rate, cap, outputLatencyMs: 1000 * ((ctx.outputLatency || 0) + (ctx.baseLatency || 0)), ctxState: ctx.state });
		log(`worker klaar: ${rate} Hz, ring ${RING}/${cap}, uitvoer ${report.outputLatencyMs.toFixed(1)} ms, context ${ctx.state}`);
		beats = (await (await fetch('beats.json')).json()).beats;

		const dec = await decodeAll();
		report.load.decodeMs = +dec.ms.toFixed(0);
		const pcm = await sendPcm('rosanna', dec.bufs);
		report.load.convert = pcm;
		report.load.setTracks = await setTracks('rosanna');
		log(`geladen: decoderen ${dec.ms.toFixed(0)} ms, omzetten ${pcm.ms.toFixed(0)} ms, SetTracks ${report.load.setTracks.ms} ms`);
		dec.bufs = null;

		t0 = performance.now();
		Atomics.store(ctrl, 2, 0); // underrun counters: from the first Play on
		Atomics.store(ctrl, 4, 0);
		cmd(mix([]));
		cmd({ SetClick: { enabled: true, gain_db: -8, beats: beats.map((t, i) => ({ time: t, level: i % 4 === 0 ? 'Accent' : 'Beat' })) } });
		cmd({ SetSpectrumTap: 'master' });
		cmd('Play');
		await script();
		cmd('Pause');
		await sleep(1500);
		report.underruns = Atomics.load(ctrl, 2);
		report.underrunsAny = Atomics.load(ctrl, 4);
		summarize();
	} catch (e) {
		report.errors.push(String(e && e.stack || e));
		log('FOUT: ' + e);
	}
	if (AUTO) await fetch('/report', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(report) });
	log('klaar');
	document.title = 'klaar';
}

async function at(sec) {
	const ms = t0 + sec * 1000 - performance.now();
	if (ms > 0) await sleep(ms);
	return sec < SECS - 1;
}

async function script() {
	let muted = false;
	const muteTimer = setInterval(() => { muted = !muted; cmd(mix(muted ? ['vocals'] : [])); }, 3000);
	try {
		if (!await at(6)) return;
		cmd({ Seek: 60 });
		if (!await at(10)) return;
		cmd({ SetSpeed: 0.75 });
		if (!await at(13)) return;
		cmd({ SetPitch: 2 });
		if (!await at(16)) return;
		cmd({ SetLoop: { start: 70, end: 74, gap_s: 0, preroll_from: null, preroll_every_pass: false, count_in: { beats: 4, beat_s: 0.7, sub: 1 } } });
		cmd({ Seek: 70 });
		if (!await at(24)) return;
		cmd({ SetBandSolo: { target: 'master', band: 0 } });
		if (!await at(26)) return;
		cmd({ SetBandSolo: null });
		if (!await at(27)) return;
		cmd({ SetLoop: null });
		cmd({ SetSpeed: 1 });
		cmd({ SetPitch: 0 });
		if (!await at(30)) return;
		for (let k = 0; k < 30; k++) {
			cmd({ Scrub: { position: 100 + 0.03 * k, velocity: 0.6 } });
			await sleep(50);
		}
		cmd({ Scrub: null });
		for (let s = 33; s < 40; s += 2) {
			if (!await at(s)) return;
			cmd({ Seek: 20 + 13 * ((s * 7) % 11) });
		}
		if (!await at(40)) return;
		// A song switch while playing: decode and convert the next song during playback, then switch.
		const t = performance.now();
		const dec = await decodeAll();
		const pcm = await sendPcm('rosanna-b', dec.bufs);
		dec.bufs = null;
		cmd('Pause');
		const st = await setTracks('rosanna-b');
		cmd(mix([]));
		cmd({ Seek: 30 });
		cmd('Play');
		report.load.switchWhilePlaying = { decodeMs: +dec.ms.toFixed(0), convert: pcm, setTracks: st, totalMs: +(performance.now() - t).toFixed(0), at: since() };
		log(`wissel tijdens afspelen: ${report.load.switchWhilePlaying.totalMs} ms`);
		for (let s = Math.ceil(since()) + 2; s < SECS - 1; s += 3) {
			if (!await at(s)) return;
			cmd({ Seek: 10 + 17 * ((s * 5) % 13) });
		}
		await at(SECS - 1);
	} finally {
		clearInterval(muteTimer);
	}
}

function summarize() {
	const st = report.stats.filter((s) => s.at > 1);
	const max = (k) => Math.max(...st.map((s) => s[k] ?? 0));
	const min = (k) => Math.min(...st.filter((s) => s[k] !== null).map((s) => s[k]));
	const lats = (k) => report.stats.flatMap((s) => s.latencies[k]);
	const summary = (a) => a.length ? { n: a.length, minMs: +Math.min(...a.map((x) => x.ms)).toFixed(1), meanMs: +(a.reduce((t, x) => t + x.ms, 0) / a.length).toFixed(1), maxMs: +Math.max(...a.map((x) => x.ms)).toFixed(1), estMeanMs: +(a.reduce((t, x) => t + x.est, 0) / a.length).toFixed(1) } : null;
	report.summary = {
		underruns: report.underruns, underrunsAny: report.underrunsAny,
		busyPctMean: +(st.reduce((t, s) => t + s.busyPct, 0) / Math.max(1, st.length)).toFixed(1),
		busyPctMax: +max('busyPct').toFixed(1), worstPumpMs: +max('worstMs').toFixed(2), worstSliceMs: +max('worstSliceMs').toFixed(2),
		minFillMs: +min('minFillMs').toFixed(1), maxGapMs: +max('maxGapMs').toFixed(1), engineXruns: max('engineXruns'),
		wasmMB: +max('wasmMB').toFixed(0),
		mute: summary(lats('mute')), seek: summary(lats('seek')),
		outputLatencyMs: +report.outputLatencyMs.toFixed(1),
		spectrumFrames: report.spectrumFrames || 0,
		errors: report.errors.length,
	};
	log(JSON.stringify(report.summary, null, 1));
	log(JSON.stringify(report.load, null, 1));
}

$('go').onclick = run;
if (AUTO) run();
