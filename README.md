# BangBang HTML5

BangBang is the classic Vietnamese tank brawler, rebuilt to run in a browser. The Python server, the game data and an HTML5 client come in one folder. You can play on one Windows PC, or host it for friends on a small Linux server.

<p align="center">
  <img src=".github/media/login.jpg" width="49%" alt="Login screen with the cat-in-tank mascot">
  <img src=".github/media/lobby.jpg" width="49%" alt="Lobby">
</p>

- **Play on Windows:** double-click `Choi_Ngay.bat`. Read the Vietnamese player guide in [HUONG_DAN.md](HUONG_DAN.md).
- **Host it:** see [Self-hosting](#self-hosting).
- **Rust engine:** see [Rust battle engine](#rust-battle-engine-coming-next).

All clips below were recorded in a real local match on the practice map. The test machine has no GPU, so the game runs at a lower frame rate than in a normal browser. Each preview loops; click it to open the full MP4.

## Battle animations and effects

| Thạch Sanh R: jump roll | Naruto R: Rasengan and knockback |
|---|---|
| <a href=".github/media/thachsanh_jump.mp4"><img src=".github/media/thachsanh_jump.webp" alt="Thạch Sanh shows the E cone preview, fires an arrow volley, then rolls forward and back with R."></a> | <a href=".github/media/naruto_r_knockback.mp4"><img src=".github/media/naruto_r_knockback.webp" alt="Naruto dashes in, the Rasengan explodes, the dummy is rooted and Naruto is pushed back."></a> |
| R rolls the tank 264 px toward the cursor. The roll removes stun, slow and root, and makes the tank invincible ("Vô địch") during the jump. | Naruto dashes 480 px. The blast pulls nearby enemies in and roots them ("Trói chân"). Then Naruto is pushed back 240 px. |

### Naruto: every status he puts on an enemy

<a href=".github/media/naruto_status.mp4"><img src=".github/media/naruto_status.webp" width="100%" alt="Naruto's E shots stack Chậm 25%, 50% and 75% on a dummy, the fourth shot knocks it up (Hất tung), then Space silences it (Câm lặng) and R roots it (Trói chân)."></a>

| Skill | Status on the enemy | What you see |
|---|---|---|
| E, shots 1–3 | **Chậm** 25% → 50% → 75% | Blue tint, frost ring on the ground, and the percent in the badge |
| E, 4th shot | **Hất tung** (knock-up) | The tank flies up in an arc, its shadow stays on the ground, and it lands with dust when the effect ends |
| Space | **Câm lặng** (silence), then **Chậm 50%** | "✕" marker and a badge with the game's own buff icon |
| R | **Trói chân** (root) | Chain ring around the tank |

Every badge has a ring that empties over the server duration. The same system covers 21 statuses, also stun, charm, poison, burn, stone and freeze ([`a169774`](https://github.com/betty2310/bangbang/commit/a1697743)). It changes only the drawing: position, hitbox and gameplay stay the same.

| Change | What players see | Commit |
|---|---|---|
| Crowd-control animation | Knock-up arc, knock-back hop, 21 status badges with countdown rings. | [`a169774`](https://github.com/betty2310/bangbang/commit/a1697743) |
| End-of-range mark | A bullet that flies its full range and misses leaves a white ring and small sparks, so you can see the miss. | [`222fc5e`](https://github.com/betty2310/bangbang/commit/222fc5e7) |
| Smooth enemy tanks | Remote tanks play each step for the measured packet gap. Steps that arrived after the tank stopped: 72% → 14%. | [`6a5715a`](https://github.com/betty2310/bangbang/commit/6a5715a7) |
| Transformer E | The shot now flies to the aimed point and bursts there. Before, it always flew 720 px and did nothing on a miss. | [`8a297fb`](https://github.com/betty2310/bangbang/commit/8a297fb8) |
| Tank fixes from the patch notes | Basic shots no longer break stealth. Kirito, Saitama, Ichigo, Kakashi, Ghost Rider, Doctor Strange and Assassin fixes. | [`9b62b44`](https://github.com/betty2310/bangbang/commit/9b62b44e) |

## Aiming and controls

| Circle stops at max range | Setting: walk into range, then cast |
|---|---|
| <a href=".github/media/aim_max_range.mp4"><img src=".github/media/aim_max_range.webp" alt="Ngộ Không aims Space past its range. The cyan circle stops on the dashed range ring and slides along it, then the staff lands at max range."></a> | <a href=".github/media/aim_walk_to_cast.mp4"><img src=".github/media/aim_walk_to_cast.webp" alt="In Settings the out-of-range choice changes to Tự đi tới rồi dùng. Ngộ Không aims past its range, walks into range and the staff lands on the far dummy."></a> |
| The dashed ring is the real cast range that the server checks. Aim past it and the area circle stops on the ring. With **"Dùng ở tầm xa nhất"** (default) the skill lands at max range in the aimed direction. | With **"Tự đi tới rồi dùng"** in Settings → Chiến đấu, the tank walks toward the point and casts as soon as it is in range. Any move key cancels the walk. |

| Change | What players see | Commit |
|---|---|---|
| Circle preview and range ring | Cyan area with a glowing edge, a turning dashed ring and a center mark. A dashed ring at the skill's range shows how far you can cast. Red only when out of range. | [`4ba453b`](https://github.com/betty2310/bangbang/commit/4ba453b7), [`4713b21`](https://github.com/betty2310/bangbang/commit/4713b212) |
| Out-of-range setting | Cast at max range in the aimed direction, or walk into range and then cast. Works in quick cast and normal cast, and the browser keeps the choice. | [`f9198b3`](https://github.com/betty2310/bangbang/commit/f9198b3d) |
| Line previews match the server | An audit of 92 line skills fixed more than 40 previews whose length or width did not match the real hit area (Transformer R, Gundam R, Thor Space, Naruto Space, and more). | [`f3a261b`](https://github.com/betty2310/bangbang/commit/f3a261b0) |
| Area and target previews | 17 point skills that drew nothing now show their area. Target skills show the pick circle and a lock ring on the tank you would hit. | [`d576c67`](https://github.com/betty2310/bangbang/commit/d576c675) |
| Rebindable guild skill key | The guild skill is no longer locked to Q. | [`54f0bad`](https://github.com/betty2310/bangbang/commit/54f0badb) |
| Scoreboard on G | Hold G to see kills, deaths and assists of both teams. | [`32cbbca`](https://github.com/betty2310/bangbang/commit/32cbbcad) |
| Full screen everywhere | Full screen stays on across the lobby, battles and results. | [`f36e967`](https://github.com/betty2310/bangbang/commit/f36e9678) |
| Held keys keep working | A held move key no longer stops after a respawn or a click on a skill button. | [`d09fe93`](https://github.com/betty2310/bangbang/commit/d09fe93b) |

<p align="center">
  <img src=".github/media/settings.jpg" width="49%" alt="Battle settings: quick cast, key binds and the out-of-range setting">
  <img src=".github/media/scoreboard.jpg" width="49%" alt="Scoreboard while G is held">
</p>

## Speed

Numbers come from the work threads: scripted 5v5 bot battles in Chrome, and probes from Vietnamese networks.

| Area | Before | After | Commit |
|---|---|---|---|
| Ping from Vietnam (server in Singapore) | 60–190 ms, with stalls over 1 s | 31–69 ms | [`f93863d`](https://github.com/betty2310/bangbang/commit/f93863d5) |
| Ping inside the server bridge | 2.8 ms | 0.4–0.5 ms | [`f93863d`](https://github.com/betty2310/bangbang/commit/f93863d5) |
| Ping from Vietnam (server moved to Ho Chi Minh City) | 31–69 ms | 2–5 ms in HCMC, 20–30 ms from Hanoi | server move |
| Login screen download | 38.5 MB | 7.2 MB | [`6a083a6`](https://github.com/betty2310/bangbang/commit/6a083a67) |
| Repeat visit download | 8.9 MB | 0 MB | [`6a083a6`](https://github.com/betty2310/bangbang/commit/6a083a67) |
| Battle on a slow CPU | 48 fps, 40 stalls | 59 fps, 0 stalls | [`1286d48`](https://github.com/betty2310/bangbang/commit/1286d481) |
| Longest texture upload in battle | 283 ms | 40 ms | [`1286d48`](https://github.com/betty2310/bangbang/commit/1286d481) |
| Lobby without a GPU | 3.5 fps | 60 fps | [`1286d48`](https://github.com/betty2310/bangbang/commit/1286d481) |
| Browser memory in battle | 2.35 GB | 1.55 GB | [`f08b603`](https://github.com/betty2310/bangbang/commit/f08b6037) |
| Draw time per frame, slow CPU (p99) | 13.0 ms | 9.3 ms | [`f08b603`](https://github.com/betty2310/bangbang/commit/f08b6037) |
| Short stops of enemy tanks, per tank per minute | 29.8 | 12.6 | [`6a5715a`](https://github.com/betty2310/bangbang/commit/6a5715a7) |
| Server CPU per match | 59% | 22% | [`e183d8b`](https://github.com/betty2310/bangbang/commit/e183d8be) |
| Server disk writes | 17.6 MB/s | 0.43 MB/s | [`e183d8b`](https://github.com/betty2310/bangbang/commit/e183d8be) |

New settings: an FPS limit (free, 60, 120, 144) and an **F3** overlay with FPS, frame times, stalls, renderer, texture memory and ping.

<p align="center"><img src=".github/media/perf_overlay.jpg" width="70%" alt="F3 performance overlay in a battle"></p>

## Rust battle engine (coming next)

The `engine/` folder holds a new battle engine in Rust. It replaces only the battle simulation. The lobby, network and database code stay in Python. Every Rust result must be the same as the Python result, bit for bit: the checks compare packets, bytes per player and database rows.

| Measure (same recorded matches) | Python | Rust |
|---|---|---|
| Mean tick, rooms with 2 / 4 / 6 players | 246 / 369 / 445 µs | 20 / 25 / 34 µs |
| 5v5 bot match: p99 tick | 15.3 ms | 1.39 ms |
| 5v5 bot match: longest tick | 180 ms | 12.8 ms |
| 5v5 bot match: ticks over 25 ms | 58 | 0 |
| 5v5 Bot V3 match with a stuck bot: longest tick | 435 ms | 22.8 ms |
| Engine CPU for the same match | 1× | 12–15× less |

**Status: not switched on.** The server uses Python unless you set `BB_ENGINE=rust`. Today Rust runs PvP rooms on maps 4 and 34 when every tank is one of the 45 ported tanks (of 93) and nobody has a guild or booster build. All other rooms fall back to Python in the same process. The rest of PvP comes first; PvE and world boss come after. See [engine/README.md](engine/README.md).

## Self-hosting

These notes come from the live server. Replace `game.example.com` with your domain.

### Server

- **Linux, x86-64**, with glibc 2.34 or newer: Ubuntu 22.04+ or Debian 12+. Do not use a panel image (aaPanel, OpenLiteSpeed); it takes ports 80 and 443.
- **Python 3.13.** The server needs only the standard library. Do not copy `runtime/python`; that is the Windows Python.
- **Single-core speed matters most.** All shared matches run in one Python thread at 50 ticks per second. A 2 vCPU, 2 GB VPS runs two full 5v5 matches at once. A fast CPU helps more than more cores.
- **Put the server near your players.** For players in Vietnam, a VPS in Vietnam gave 2–30 ms. A Singapore cloud VM gave 31–69 ms.
- **Disk:** about 3.2 GB for the game files.
- Packages: `python3.13 caddy rsync sqlite3`. Add `brotli zstd` for precompressed files, and `build-essential` plus rustup to build the Rust engine.

### Layout

| Path | Owner | Contents |
|---|---|---|
| `/opt/bangbang` | root, read-only | The repository files, without `.git` and `runtime/python` |
| `/opt/bangbang/data/packet_log` | `bangbang` | Diagnostic log (off by default) |
| `/var/lib/bangbang/bangbang.sqlite3` | `bangbang`, mode 640 | The live database. Copy `data/bangbang.sqlite3` here once. Never overwrite it later. |
| `/var/lib/bangbang/admin_buff.key` | `bangbang`, mode 600 | Admin key. The server makes it on first start. Keep it outside `www/`. |

```sh
git ls-files -z | grep -zv '^runtime/python/' | rsync -a --from0 --files-from=- ./ server:/opt/bangbang/
sudo useradd --system --home /var/lib/bangbang --shell /usr/sbin/nologin bangbang
```

### systemd unit: `/etc/systemd/system/bangbang.service`

```ini
[Unit]
Description=BangBang HTML5 game server
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User=bangbang
Group=bangbang
WorkingDirectory=/opt/bangbang
Environment=BB_DATABASE=/var/lib/bangbang/bangbang.sqlite3
Environment=BB_ACCELERATION=auto
ExecStart=/usr/bin/python3.13 -I -B -X utf8 server/app.py --bind 127.0.0.1 --port 19083 --html5-local --native-port 49119 --enable-admin-buff --admin-key-file /var/lib/bangbang/admin_buff.key --log-level WARNING
Restart=always
RestartSec=3
# SIGINT lets the server finish its SQLite checkpoint.
KillSignal=SIGINT
TimeoutStopSec=20
NoNewPrivileges=true
ProtectSystem=strict
ProtectHome=true
PrivateTmp=true
ReadWritePaths=/var/lib/bangbang /opt/bangbang/data/packet_log

[Install]
WantedBy=multi-user.target
```

- `BB_ACCELERATION=auto` loads the bundled C++ geometry library. `curl 127.0.0.1:19083/health` must show `combat_acceleration.active` = `cpp`.
- Leave `BB_ENGINE` unset (Python). To try the Rust engine, build it as [engine/README.md](engine/README.md) says (on the server: `PYO3_PYTHON=/usr/bin/python3.13 cargo build --release`), add `Environment=BB_ENGINE=rust`, and restart. To undo, remove the line and restart.
- Leave `BB_SHARED_CHECKPOINT_SECONDS` and `BB_BATTLE_JOURNAL_DIR` unset.

### Caddy: `/etc/caddy/Caddyfile`

```caddy
game.example.com {
	encode zstd gzip
	redir / /html5/ 302
	redir /index.html /html5/ 302

	# The admin page is for SSH tunnels only.
	@admin path /admin /admin/*
	respond @admin 404

	# Caddy serves the static files itself, with long cache times for versioned URLs.
	@static {
		method GET HEAD
		not path /admin /admin/* /api/* /html5/ws /capi* /health
		file {
			root /opt/bangbang/www
			try_files {path} {path}index.html
		}
	}
	handle @static {
		root * /opt/bangbang/www
		@versioned query v=*
		header @versioned Cache-Control "public, max-age=31536000, immutable"
		header ?Cache-Control "no-cache"
		file_server {
			precompressed br zstd
		}
	}

	reverse_proxy 127.0.0.1:19083
}
```

- The proxy must run on the same host and keep the `Host` header. The game WebSocket (`/html5/ws`) checks that `Host` matches `Origin`, and it accepts `X-Forwarded-Proto: https` only from 127.0.0.1.
- `precompressed br zstd` needs `.br` and `.zst` files next to the originals. A small timer can make them every minute. A copy is valid only while its modification time equals the source file's, so delete stale copies before each start. When no compressed copy exists, Caddy sends the plain file.
- Caddy gets the Let's Encrypt certificate by itself.

### DNS and firewall

- **Use "DNS only" (grey cloud) on Cloudflare.** The Cloudflare proxy sent Vietnamese traffic through Hong Kong and added 1 s stalls. With the proxy on, the TLS-ALPN challenge also fails, so keep port 80 open.
- Open only 22, 80 and 443 (and UDP 443 for HTTP/3). The game ports 19083 and 49119 must not be reachable from outside.

### Admin page

The admin page creates accounts and sends items by mail. It accepts only local connections.

1. `ssh -L 19083:127.0.0.1:19083 you@server`
2. Type `http://127.0.0.1:19083/admin/buff/` into the address bar. Do not click a link to it; the page refuses cross-site requests.
3. Paste the content of `/var/lib/bangbang/admin_buff.key`.

### Backups

Use SQLite's online backup, never a plain file copy:

```sh
sqlite3 /var/lib/bangbang/bangbang.sqlite3 ".backup /var/backups/bangbang/bangbang-$(date +%F).sqlite3"
sqlite3 /var/backups/bangbang/bangbang-$(date +%F).sqlite3 "PRAGMA integrity_check"
```

Backups hold password hashes, so give them mode 600. Never delete the `-wal` or `-shm` files while the server runs.

### Updates

1. List the changed files: `git diff --name-only <live-commit> origin/main`.
2. Back up the database and the files you will replace.
3. Unpack the new files: `git archive origin/main <files> | tar x --no-same-owner --no-same-permissions -m -C /opt/bangbang`.
4. Restart only if `server/` or `engine/` changed. A restart ends all running matches, so do it when `/health` shows `shared_battles.rooms` = 0. Changes in `www/` go live without a restart.
5. Check `/health`, open `/html5/`, log in and play one match.

When you change a JavaScript file, also change its `?v=` in `www/html5/index.html`. Otherwise browsers keep the old copy.

### Known issues

- A player who leaves a shared match and logs in again can get "already in another match" until the next restart.
- One character can have one session. A second login shows "GATE … (1011)". The new client offers to take over the session instead.
- Delete an account fully, with all its rows. Leftover rows make new characters fail with "AUTH … (1011)". Never delete the base profile `html5_seed_local`.

## Repository layout

| Path | Contents |
|---|---|
| `Choi_Ngay.bat` | Windows launcher |
| `server/` | Python game server, admin web, bots and the C++ geometry library in `server/native/` |
| `www/html5/` | HTML5 client |
| `www/rez/`, `www/*.swf` | Original game assets and the old Flash client |
| `data/` | Sample database and game tables |
| `engine/` | Rust battle engine (off by default) |
| `runtime/python/` | Portable Python 3.13 for Windows |
| `.agents/setup`, `.amp/services.yaml` | Setup for Amp orbs |
