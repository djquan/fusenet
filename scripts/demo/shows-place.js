// Whether the page shows where this machine is: `name`, its name on the tailnet, or an address of a
// tailnet or a home network, in the markup or in what a field holds. screenshots.sh evaluates it on
// each page, since the repository its pictures go to is public.
(name) => {
  const fields = [...document.querySelectorAll('input, textarea')].map((field) => field.value);
  const shown = [document.documentElement.innerHTML, ...fields].join('\n');
  const address = /\b(100\.(6[4-9]|[7-9]\d|1[01]\d|12[0-7])|192\.168|10\.\d+|172\.(1[6-9]|2\d|3[01]))\.\d+\.\d+\b/;
  return shown.includes(name) || address.test(shown);
}
