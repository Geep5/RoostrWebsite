// Served as main.js and roostr_web.js, which the app before this one was made of. A page of it
// that a browser kept (going back, a tab brought back, one opened while the site was changing)
// asks for them, and would wait on its loading card for good: it starts over as today's page.
// Only once in a while, so that a page that stays the old one doesn't go round.
const KEY = "roostr-started-over";
try {
	if (Date.now() - Number(sessionStorage.getItem(KEY) ?? 0) > 30_000) {
		sessionStorage.setItem(KEY, String(Date.now()));
		location.reload();
	}
} catch (error) {
	console.warn("Roostr has changed: reload this page.", error);
}
// What the old main.js takes from roostr_web.js.
export default () => new Promise(() => {});
export const run = () => {};
