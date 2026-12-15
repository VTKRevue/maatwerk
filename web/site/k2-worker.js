// Maatwerk in the browser (W3b): the analysis worker of the spectrum above the piano (K2). A module worker that
// instantiates the page's own wasm module (mw_web.js, from the cache) and drives its K2Worker
// (crates/mw-web/src/web/k2.rs): the mono sums the audio worker made (resampled to 11 kHz here), a selection to
// compute, the result back to the page as JSON. Messages that arrive while the module loads wait.
import init, { K2Worker } from './mw_web.js';

let k2 = null;
const waiting = [];

function post(json) {
	if (json) postMessage({ t: 'k2', done: json });
}

function handle(m) {
	switch (m.t) {
		case 'tracks':
			k2.tracks(m.gen, m.song);
			break;
		case 'mono': {
			const again = k2.add_mono(m.song, m.id, m.rate, m.data);
			// The module copied it: its memory goes at once (review fix A3; `free` in engine-worker.js).
			try {
				if (m.data.buffer.transfer && !m.data.buffer.detached) m.data.buffer.transfer(0);
			} catch (_) { /* collected later */ }
			if (again) post(k2.recompute());
			break;
		}
		case 'release':
			k2.release();
			break;
		case 'compute':
			post(k2.compute(m.key, m.now, m.playing));
			break;
	}
}

onmessage = (e) => {
	if (k2) {
		try { handle(e.data); } catch (err) { postMessage({ t: 'error', message: String(err) }); }
	} else {
		waiting.push(e.data);
	}
};

init().then(() => {
	k2 = new K2Worker();
	for (const m of waiting.splice(0)) handle(m);
}).catch((err) => postMessage({ t: 'error', message: 'k2: ' + String(err) }));
