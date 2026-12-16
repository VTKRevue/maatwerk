// Beheer → Versie (core/beheer.py): asks before it updates, and while the server is at it, asks every few seconds how
// things stand and reloads once that changes. A failed request (the app restarts) is simply tried again.
'use strict';

(() => {
	const form = document.getElementById('bijwerken');
	if (form) form.addEventListener('submit', (e) => { if (!confirm(form.dataset.confirm)) e.preventDefault(); });

	const page = document.getElementById('versie');
	if (!page || !page.dataset.poll) return;
	const poll = async () => {
		try {
			const r = await fetch(page.dataset.poll, { credentials: 'same-origin', cache: 'no-store' });
			if (r.ok) {
				const now = await r.json();
				if (now.key !== page.dataset.key) { location.reload(); return; }
			}
		} catch (e) { /* restarting: try again */ }
		setTimeout(poll, 3000);
	};
	setTimeout(poll, 3000);
})();
