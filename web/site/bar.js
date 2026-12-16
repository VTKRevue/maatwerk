// The top bar of the server's pages and the help page (DESIGN "Changes after 0.7.3: one top bar"; the CSS: bar.css).
// - The dropdowns are <details>: Enter/Space and a click open them (the browser's own); this script closes the
//   other one, keeps the open one on the screen, and closes it with Esc or a click outside.
// - "Probleem melden" / "Idee voorstellen" go to the app's `?melden=…`; opened from the app's tab (☰ → Help, the
//   Beheer pages), the app's tab opens the dialog instead and this tab closes, so you are back in the app. The
//   logo does the same when that tab still runs the app (main.js's __mwActive).
// - The help page (a file of the web bundle, no template) has only the logo in its markup: with
//   `<header id="mwb" data-base="../">` this script asks `api/ik` (same origin, the session cookie) and builds the
//   rest as server/templates/_bar.html does (keep the two alike). Without an answer the logo stays alone.
(() => {
	'use strict';
	const bar = document.getElementById('mwb');
	if (!bar) return;

	// ------------------------------------------------------------------------------------------ the help page's bar
	const base = bar.dataset.base;

	function el(tag, cls, text) {
		const e = document.createElement(tag);
		if (cls) e.className = cls;
		if (text !== undefined) e.textContent = text;
		return e;
	}
	function link(href, text, cls) {
		const a = el('a', cls, text);
		a.href = href;
		return a;
	}
	function caret() { return el('i', 'mwb-caret'); }
	function dropdown(name, extraCls, rows, chip) {
		const d = el('details', 'mwb-menu' + (extraCls ? ' ' + extraCls : ''));
		const s = el('summary', 'mwb-item', name);
		s.setAttribute('aria-label', chip ? `${name}, ${chip} nieuw` : name); // the count, also where it is short
		if (chip) {
			const c = el('span', 'mwb-chip');
			c.append(el('span', 'mwb-n-long', chip + ' nieuw'), el('span', 'mwb-n-short', String(chip)));
			s.append(c);
		}
		s.append(caret());
		const pop = el('div', 'mwb-pop');
		pop.append(...rows);
		d.append(s, pop);
		return d;
	}
	const BEHEER = [['Pakketten', 'beheer/pakketten/'], ['Toegang', 'beheer/toegang/'], ['Logboek', 'beheer/logboek/'],
		['Status', 'beheer/status/'], ['Statistieken', 'beheer/statistieken/'], ['Versie', 'beheer/versie/']];

	function build(ik) {
		const b = ik.beheerder === true;
		bar.classList.toggle('mwb-beheerder', b);
		const items = el('div', 'mwb-items');
		const rows = [
			link(base + '?melden=probleem', 'Probleem melden…'),
			link(base + '?melden=idee', 'Idee voorstellen…'),
			link(base + 'mijn-gegevens/#meldingen', 'Mijn meldingen'),
		];
		rows[0].dataset.melden = 'probleem';
		rows[1].dataset.melden = 'idee';
		if (b) rows.push(el('hr'), link(base + 'beheer/meldingen/', 'Alle meldingen (Beheer)'));
		const nieuw = b && ik.meldingen && ik.meldingen.nieuw > 0 ? ik.meldingen.nieuw : 0;
		items.append(dropdown('Meldingen', '', rows, nieuw));
		if (b) {
			const inline = el('div', 'mwb-beheer');
			inline.setAttribute('role', 'group');
			inline.setAttribute('aria-label', 'Beheer');
			inline.append(...BEHEER.map(([t, p]) => link(base + p, t, 'mwb-item')));
			items.append(inline, dropdown('Beheer', 'mwb-beheer-menu', BEHEER.map(([t, p]) => link(base + p, t))));
		}
		const right = el('div', 'mwb-right');
		right.append(link(base + 'mijn-gegevens/', 'Mijn gegevens', 'mwb-item mwb-mijn'));
		if (ik.voornaam) right.append(el('span', 'mwb-name', ik.voornaam));
		const form = el('form', 'mwb-logout');
		form.method = 'post';
		form.action = base + 'logout/';
		const token = el('input');
		token.type = 'hidden';
		token.name = 'csrfmiddlewaretoken';
		token.value = ik.csrf || '';
		const button = el('button', '', 'Uitloggen');
		button.type = 'submit';
		form.append(token, button);
		right.append(form);
		bar.append(items, right);
		wire();
	}

	if (base !== undefined) {
		fetch(base + 'api/ik', { credentials: 'same-origin', cache: 'no-store', headers: { Accept: 'application/json' } })
			.then((r) => (r.ok ? r.json() : null))
			.then((ik) => { if (ik && typeof ik === 'object' && 'beheerder' in ik) build(ik); })
			.catch(() => { /* no network or no server: the logo alone */ });
	}

	// ------------------------------------------------------------------------------------------------ behaviour
	// The app's tab that opened this one (same origin), or null.
	function appTab() {
		try {
			return window.opener && !window.opener.closed ? window.opener : null;
		} catch (e) {
			return null;
		}
	}

	// Back to the app's tab: bring it forward (where the browser lets a page do that), then close this one.
	function back(app) {
		try { app.focus(); } catch (x) { /* another browser's rule */ }
		window.close();
	}

	const menus = () => [...bar.querySelectorAll('details.mwb-menu')];
	function close(d, focus) {
		if (!d.open) return;
		d.open = false;
		if (focus) d.querySelector('summary').focus();
	}
	// Keeps an open dropdown on the screen (8 px from the right edge on a phone).
	function place(d) {
		const pop = d.querySelector('.mwb-pop');
		pop.style.left = '0px';
		const r = pop.getBoundingClientRect();
		const over = r.right - (document.documentElement.clientWidth - 8);
		if (over > 0) pop.style.left = -Math.min(over, r.left - 8) + 'px';
	}

	function wire() {
		for (const d of menus()) {
			if (d.dataset.wired) continue;
			d.dataset.wired = '1';
			// On the `open` attribute itself (a microtask, before the next paint; `toggle` may come a frame later):
			// the other one closes, this one is kept on the screen.
			new MutationObserver(() => {
				if (!d.open) return;
				for (const o of menus()) if (o !== d) close(o, false);
				place(d);
			}).observe(d, { attributes: true, attributeFilter: ['open'] });
			// Focus leaving it (Tab past the last row, Shift+Tab before it) closes it.
			d.addEventListener('focusout', (e) => {
				if (d.open && !(e.relatedTarget && d.contains(e.relatedTarget))) close(d, false);
			});
		}
		for (const a of bar.querySelectorAll('a[data-melden]')) {
			if (a.dataset.wired) continue;
			a.dataset.wired = '1';
			a.addEventListener('click', (e) => {
				const app = appTab();
				let done = false;
				try {
					done = !!(app && typeof app.__mwMelden === 'function' && app.__mwMelden(a.dataset.melden));
				} catch (x) {
					done = false;
				}
				if (!done) return; // the app's page with ?melden=… (in this tab)
				e.preventDefault();
				back(app);
			});
		}
	}
	wire();

	// The logo: opened from the app's tab (which still runs the app), this tab closes and that one is there again;
	// otherwise (on its own, or that tab stepped back or is at the login) the app's page.
	const brand = bar.querySelector('.mwb-brand');
	if (brand) brand.addEventListener('click', (e) => {
		const app = appTab();
		let running = false;
		try { running = !!(app && typeof app.__mwActive === 'function' && app.__mwActive()); } catch (x) { running = false; }
		if (!running) return;
		e.preventDefault();
		back(app);
	});

	document.addEventListener('keydown', (e) => {
		if (e.key !== 'Escape') return;
		for (const d of menus()) if (d.open) { close(d, d.contains(document.activeElement)); e.preventDefault(); }
	});
	document.addEventListener('pointerdown', (e) => {
		for (const d of menus()) if (d.open && !d.contains(e.target)) close(d, false);
	});
	// A breakpoint crossed (the inline Beheer pages ⇄ "Beheer ▾", the narrow layout): the open dropdown closes; still
	// open after a resize, it is kept on the screen.
	const layouts = ['(max-width: 1179.98px)', '(max-width: 759.98px)', '(max-width: 399.98px)'];
	for (const q of layouts) {
		const m = window.matchMedia(q);
		const shut = () => { for (const d of menus()) close(d, false); };
		if (m.addEventListener) m.addEventListener('change', shut); else m.addListener(shut);
	}
	window.addEventListener('resize', () => { for (const d of menus()) if (d.open) place(d); });
	// A row followed in this tab (or the browser's back/forward cache): the dropdown is closed again.
	window.addEventListener('pageshow', () => { for (const d of menus()) close(d, false); });
})();
