const count = document.getElementById('count');
const button = document.getElementById('press');
const status = document.getElementById('status');
const format = new Intl.NumberFormat('en-GB');

let socket;
let attempts = 0;

function setStatus(state, text) {
  status.dataset.state = state;
  status.textContent = text;
}

function connect() {
  const scheme = location.protocol === 'https:' ? 'wss:' : 'ws:';
  socket = new WebSocket(`${scheme}//${location.host}/ws`);

  socket.addEventListener('open', () => {
    attempts = 0;
    button.disabled = false;
    setStatus('live', 'Live');
  });

  socket.addEventListener('message', (event) => {
    const value = Number(event.data);
    if (Number.isSafeInteger(value)) count.textContent = format.format(value);
  });

  socket.addEventListener('close', () => {
    button.disabled = true;
    setStatus('offline', 'Reconnecting');
    const delay = Math.min(1000 * 2 ** attempts, 15000);
    attempts += 1;
    setTimeout(connect, delay);
  });
}

button.addEventListener('click', () => {
  if (socket?.readyState !== WebSocket.OPEN) return;
  socket.send('press');
  button.classList.remove('pressed');
  void button.offsetWidth;
  button.classList.add('pressed');
});

connect();
