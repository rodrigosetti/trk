const form = document.querySelector('form');
const output = document.querySelector('pre');
form.onsubmit = async event => {
  event.preventDefault();
  const input = form.querySelector('input');
  const body = JSON.stringify({code: input.value.trim()});
  input.value = '';
  try {
    const session = await fetch('/api/v1/session', {
      method: 'POST', headers: {'Content-Type': 'application/json'}, body, redirect: 'error'
    });
    if (!session.ok) throw new Error();
    const {token} = await session.json();
    const dashboard = await fetch('/api/v1/dashboard', {
      headers: {Authorization: `Bearer ${token}`}, redirect: 'error'
    });
    if (!dashboard.ok) throw new Error();
    output.textContent = JSON.stringify(await dashboard.json(), null, 2);
    form.hidden = true;
  } catch {
    output.textContent = 'Could not read the dashboard. Request a new code and try again.';
  }
};
