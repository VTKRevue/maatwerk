// Maatwerk's audio output (W3a, DESIGN "W3a"): copies the engine worker's ring (engine-worker.js) to the speakers.
// Never computes: a render quantum without 128 frames ready plays silence and counts an underrun (in ctrl, while the
// worker runs; separately while the transport plays). Layout of ring and ctrl: see engine-worker.js.
'use strict';

const B = 128;
const C = { W: 0, R: 1, UNDER: 2, PLAYING: 3, UNDER_ANY: 4, READS: 5, RUNNING: 6, TARGET: 7, MIN_FILL: 8 };

class OutputProcessor extends AudioWorkletProcessor {
	constructor(options) {
		super();
		const o = options.processorOptions;
		this.ring = new Float32Array(o.ring);
		this.ctrl = new Int32Array(o.ctrl);
		this.mask = this.ring.length / 2 - 1;
	}

	process(_inputs, outputs) {
		const out = outputs[0], L = out[0], R = out[1], c = this.ctrl;
		const w = Atomics.load(c, C.W), r = Atomics.load(c, C.R), q = (w - r) | 0;
		if (q >= B && L.length === B) {
			const ring = this.ring;
			let i = 2 * (r & this.mask);
			if (R) for (let k = 0; k < B; k++, i += 2) { L[k] = ring[i]; R[k] = ring[i + 1]; }
			else for (let k = 0; k < B; k++, i += 2) L[k] = 0.5 * (ring[i] + ring[i + 1]);
			Atomics.store(c, C.R, (r + B) | 0);
			// The lowest fill while the transport plays (a starved ring while stopped only delays the start).
			if (q < Atomics.load(c, C.MIN_FILL) && Atomics.load(c, C.PLAYING)) Atomics.store(c, C.MIN_FILL, q);
		} else {
			for (const ch of out) ch.fill(0);
			if (Atomics.load(c, C.RUNNING)) {
				Atomics.add(c, C.UNDER_ANY, 1);
				if (Atomics.load(c, C.PLAYING)) Atomics.add(c, C.UNDER, 1);
			}
		}
		Atomics.add(c, C.READS, 1);
		return true;
	}
}

registerProcessor('maatwerk-output', OutputProcessor);
