# Counter

One button and one number: how many times anyone has pressed it, updating live for everyone viewing the page. No accounts.

Production hostname: <https://counter.chickensplash.dpdns.org>.

## How it works

- A single Rust binary (axum, tokio) serves the page from `public/` and a WebSocket at `/ws`.
- Each press is a `press` text message. The total lives in memory and goes out to every viewer at most every 100 ms, only when it changed.
- The total is saved to `DATA_DIR/count` once a second when it changed, and on shutdown (write to a temporary file, then rename).
- Abuse limits: 20 presses a second per IP (token bucket, extra presses are dropped), 10 connections per IP, 1000 in total, 64-byte messages. The client IP comes from `cf-connecting-ip`, which is safe only because the container is reachable through the Cloudflare tunnel alone.
- WebSocket upgrades are refused unless `Origin` is in `ALLOWED_ORIGINS`.
- Strict CSP (no inline script or style), `nosniff`, `no-referrer`, `no-cache` on every response.
- The image is a static binary on `scratch` (about 4.4 MB, a few MB of RAM). With no shell in the image, `counter healthcheck` is the container healthcheck.

## Configuration

| Variable | Default | |
|---|---|---|
| `PORT` | `3000` | |
| `DATA_DIR` | `data` (`/data` in the image) | holds `count` |
| `PUBLIC_DIR` | `public` (`/app/public` in the image) | |
| `ALLOWED_ORIGINS` | `https://counter.chickensplash.dpdns.org` | comma-separated |

## Local development

```sh
docker compose -f dev/docker-compose.yml up -d --build --wait
```

Open <http://localhost:8094>. The page is bind-mounted, so edits under `public/` show on refresh. Changes to `src/` need the `--build` again.

Without Docker:

```sh
ALLOWED_ORIGINS=http://localhost:3000 cargo run
```

## Deploy (homelab)

First time, in `~/homelab`:

```sh
git clone https://github.com/ChickenSplash/counter.git
cd counter
docker compose up -d --build --wait
```

Then add the public hostname `counter.chickensplash.dpdns.org` → `http://counter:3000` to the tunnel in the Cloudflare dashboard.

Updates: `git pull`, then `docker compose up -d --build --wait`. Changes under `public/` only need the `git pull`.

The count lives in the `counter_counter_data` volume. To set it by hand, stop the container, write the number into `count` in that volume and start it again.
