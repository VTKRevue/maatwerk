// Beheer → Pakketten: a package uploaded in chunks (library/beheer.py): progress, speed, retries, and resuming an
// interrupted upload (choose the same file again). Also: while a package is being processed the page reloads
// every few seconds, never during an upload.
'use strict';

(() => {
	const form = document.getElementById('upload');
	if (!form) return;
	const input = form.querySelector('input[type=file]');
	const button = form.querySelector('button');
	const bar = document.getElementById('upload-bar');
	const text = document.getElementById('upload-text');
	const urls = { start: form.dataset.start, chunk: form.dataset.chunk, done: form.dataset.done };
	let uploading = false;

	const csrf = () => (document.cookie.match(/(?:^|; )maatwerk_csrftoken=([^;]*)/) || [])[1] || '';
	const mb = (n) => (n / 1e6).toFixed(n < 1e8 ? 1 : 0);
	const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
	const show = (msg, error) => { text.textContent = msg; text.className = error ? 'status-mislukt' : 'muted'; };

	async function post(url, body, type) {
		const r = await fetch(url, {
			method: 'POST', body, credentials: 'same-origin',
			headers: { 'X-CSRFToken': csrf(), 'Content-Type': type },
		});
		let data = {};
		try { data = await r.json(); } catch (e) { /* a proxy's own error page */ }
		return { status: r.status, data };
	}

	async function upload(file) {
		uploading = true;
		button.disabled = input.disabled = true;
		bar.hidden = false;
		const start = await post(urls.start, JSON.stringify({ name: file.name, size: file.size, modified: file.lastModified }), 'application/json');
		if (start.status !== 200) throw new Error(start.data.fout || `De server antwoordde ${start.status}.`);
		let { id, received: offset, chunk } = start.data;
		if (offset > 0) show(`Verder waar het was: ${mb(offset)} van ${mb(file.size)} MB.`);
		const chunkUrl = urls.chunk.replace('/0/', `/${id}/`);
		const t0 = performance.now(), from = offset;
		let tries = 0;
		while (offset < file.size) {
			const part = file.slice(offset, Math.min(file.size, offset + chunk));
			let r;
			try {
				r = await post(`${chunkUrl}?offset=${offset}`, part, 'application/octet-stream');
			} catch (e) {
				r = { status: 0, data: {} };
			}
			if (r.status === 200 || r.status === 409) {
				offset = r.data.received;
				tries = 0;
			} else if (r.status === 413 && chunk > 256 * 1024) {
				chunk = Math.floor(chunk / 4);  // a proxy with a small body limit
			} else if (r.status === 403 || r.status === 404) {
				throw new Error(r.data.fout || 'De upload werd geweigerd (ingelogd als beheerder?).');
			} else {
				tries += 1;
				if (tries > 8) throw new Error('De verbinding blijft wegvallen.');
				show(`Verbinding weg; opnieuw proberen (${tries}) …`);
				await sleep(Math.min(30, 2 ** (tries - 1)) * 1000);
				continue;
			}
			const s = (performance.now() - t0) / 1000;
			const speed = (offset - from) / Math.max(s, 0.001);
			const left = speed > 0 ? (file.size - offset) / speed : 0;
			bar.value = offset / file.size;
			show(`${mb(offset)} van ${mb(file.size)} MB · ${mb(speed)} MB/s · nog ${left < 90 ? Math.ceil(left) + ' s' : Math.ceil(left / 60) + ' min'}`);
		}
		show('Nakijken …');
		const done = await post(urls.done.replace('/0/', `/${id}/`), '', 'application/json');
		if (done.status !== 200) throw new Error(done.data.fout || `De server antwoordde ${done.status}.`);
		uploading = false;
		location.reload();
	}

	form.addEventListener('submit', (e) => {
		e.preventDefault();
		const file = input.files[0];
		if (!file || uploading) return;
		upload(file).catch((err) => {
			uploading = false;
			button.disabled = input.disabled = false;
			show(`${err.message} Kies hetzelfde bestand opnieuw om verder te gaan.`, true);
		});
	});
	addEventListener('beforeunload', (e) => { if (uploading) e.preventDefault(); });
	if (form.dataset.busy === '1') setInterval(() => { if (!uploading) location.reload(); }, 3000);
})();
