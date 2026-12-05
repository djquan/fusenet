// fusenet's page script. It writes text with textContent and never builds HTML: markup comes
// from the server, already escaped, and htmx swaps it in.
(() => {
  'use strict';

  const notice = document.getElementById('notice');
  let hideNotice = 0;

  const say = (text) => {
    if (!notice) return;
    notice.textContent = text;
    notice.hidden = false;
    clearTimeout(hideNotice);
    hideNotice = setTimeout(() => { notice.hidden = true; }, 8000);
  };

  // A request that fails says why, in the words the server gave.
  document.body.addEventListener('htmx:responseError', (event) => {
    const { xhr } = event.detail;
    say(xhr.responseText.trim().slice(0, 300) || `The server answered ${xhr.status}.`);
  });
  document.body.addEventListener('htmx:sendError', () => {
    say('The server did not answer. Check that fusenet is running.');
  });
})();
