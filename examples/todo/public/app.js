// The to-do app's JavaScript. Everything here is optional: without it (or in a browser) the forms still work.

// Ask before deleting: a native dialog in the desktop app, the browser's confirm() elsewhere.
document.addEventListener('submit', async (e) => {
  const form = e.target;
  const question = form.dataset.confirm;
  if (!question || form.dataset.confirmed) return;
  e.preventDefault();
  const yes = window.phpxe
    ? await phpxe.dialog.message(question, { buttons: 'yesno', kind: 'warning' })
    : confirm(question);
  if (yes) {
    form.dataset.confirmed = '1';
    form.requestSubmit();
  }
});

// The window's title shows how much is left: "To-do (3)".
if (window.phpxe) {
  const open = Number(document.getElementById('count')?.dataset.open || 0);
  phpxe.window.setTitle(open ? `To-do (${open})` : 'To-do');
}
