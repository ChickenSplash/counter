const count = document.getElementById('count');
const wrapper = document.getElementById('button');
const button = document.getElementById('press');
const format = new Intl.NumberFormat('en-GB');
const reducedMotion = matchMedia('(prefers-reduced-motion: reduce)');

let socket;
let attempts = 0;

function connect() {
  const scheme = location.protocol === 'https:' ? 'wss:' : 'ws:';
  socket = new WebSocket(`${scheme}//${location.host}/ws`);

  socket.addEventListener('open', () => {
    attempts = 0;
    button.disabled = false;
  });

  socket.addEventListener('message', (event) => {
    const value = Number(event.data);
    if (Number.isSafeInteger(value)) count.textContent = format.format(value);
  });

  socket.addEventListener('close', () => {
    button.disabled = true;
    const delay = Math.min(1000 * 2 ** attempts, 15000);
    attempts += 1;
    setTimeout(connect, delay);
  });
}

button.addEventListener('click', () => {
  if (socket?.readyState !== WebSocket.OPEN) return;
  socket.send('press');
  if (reducedMotion.matches) return;
  // A ring per press, so quick presses overlap instead of restarting one animation.
  const ring = document.createElement('span');
  ring.className = 'ring';
  ring.addEventListener('animationend', () => ring.remove());
  wrapper.append(ring);
});

connect();
