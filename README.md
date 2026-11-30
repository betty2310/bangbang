# BangBang HTML5

BangBang is the classic Vietnamese tank brawler, rebuilt to run in a browser. The Python server, the game data and an HTML5 client come in one folder. You can play on one Windows PC, or host it for friends on a small Linux server.

<p align="center">
  <img src=".github/media/login.jpg" width="49%" alt="Login screen with the cat-in-tank mascot">
  <img src=".github/media/lobby.jpg" width="49%" alt="Lobby">
</p>

- **Play on Windows:** double-click `Choi_Ngay.bat`. Read the Vietnamese player guide in [HUONG_DAN.md](HUONG_DAN.md).
- **Host it:** see [Self-hosting](#self-hosting).
- **Rust engine:** see [Rust battle engine](#rust-battle-engine-coming-next).

All media below were recorded in a real local match. The test machine has no GPU, so the frame rate in the GIFs is lower than in a normal browser.

## Battle animations and effects

| Thạch Sanh R: jump roll | Naruto R: Rasengan and knockback |
|---|---|
| ![Thạch Sanh rolls forward. The slow badge goes away and "Vô địch" shows during the roll.](.github/media/thachsanh_jump.gif) | ![Naruto dashes in, the Rasengan explodes, the enemy is rooted and Naruto is pushed back.](.github/media/naruto_r_knockback.gif) |
| The tank jumps 264 px toward the cursor. The roll removes stun, slow and root, and makes the tank invincible ("Vô địch") for the jump. | Naruto dashes 480 px. The blast pulls nearby enemies in and roots them ("Trói chân"). Then Naruto is pushed back 240 px. |

| Knock-up and status badges | Every status is easy to read |
|---|---|
| ![A tank is knocked up, then gets slow and armor-break badges.](.github/media/status_badges.gif) | ![Stun badge with spinning stars, and the F3 performance overlay.](.github/media/perf_overlay.jpg) |
| A knocked-up tank flies in an arc and lands when the server effect ends. It has a ground shadow and landing dust. Knock-back and throws make a short hop. | Stun, slow, root, silence, charm, poison, burn, stone and 13 more statuses get a tint, a ground ring, a marker and a Vietnamese label with the game's own icon. A ring around each icon empties as the effect runs out. Top left: the F3 performance overlay. |

| Change | What players see | Commit |
|---|---|---|
| Crowd-control animation | Knock-up arc, knock-back hop, 21 status badges with countdown rings. Gameplay and hitboxes do not change. | [`a169774`](https://github.com/betty2310/bangbang/commit/a1697743) |
| End-of-range mark | A bullet that flies its full range and misses leaves a white ring and small sparks, so you can see the miss. | [`222fc5e`](https://github.com/betty2310/bangbang/commit/222fc5e7) |
| Smooth enemy tanks | Remote tanks play each step for the measured packet gap. Steps that arrived after the tank stopped: 72% → 14%. | [`6a5715a`](https://github.com/betty2310/bangbang/commit/6a5715a7) |
| Transformer E | The shot now flies to the aimed point and bursts there. Before, it always flew 720 px and did nothing on a miss. | [`8a297fb`](https://github.com/betty2310/bangbang/commit/8a297fb8) |
| Tank fixes from the patch notes | Basic shots no longer break stealth. Kirito, Saitama, Ichigo, Kakashi, Ghost Rider, Doctor Strange and Assassin fixes. | [`9b62b44`](https://github.com/betty2310/bangbang/commit/9b62b44e) |

## Aiming and controls

| Circle skill preview | Line skill preview |
|---|---|
| ![Cyan circle at the aim point, with a dashed range ring around the tank.](.github/media/aim_circle.jpg) | ![Transformer R laser preview drawn at its real 720 px length.](.github/media/aim_line.jpg) |

| Change | What players see | Commit |
|---|---|---|
| Circle preview | Cyan area with a glowing edge, a turning dashed ring and a center mark. A dashed ring shows the cast range. Red only when out of range. | [`4ba453b`](https://github.com/betty2310/bangbang/commit/4ba453b7), [`4713b21`](https://github.com/betty2310/bangbang/commit/4713b212) |
| Line previews match the server | An audit of 92 line skills fixed more than 40 previews whose length or width did not match the real hit area (Transformer R, Gundam R, Thor Space, Naruto Space, and more). | [`f3a261b`](https://github.com/betty2310/bangbang/commit/f3a261b0) |
| Area and target previews | 17 point skills that drew nothing now show their area. Target skills show the pick circle and a lock ring on the tank you would hit. | [`d576c67`](https://github.com/betty2310/bangbang/commit/d576c675) |
| Out-of-range setting | Cast at max range in the aimed direction, or walk into range and then cast. | [`f9198b3`](https://github.com/betty2310/bangbang/commit/f9198b3d) |
| Rebindable guild skill key | The guild skill is no longer locked to Q. | [`54f0bad`](https://github.com/betty2310/bangbang/commit/54f0badb) |
| Scoreboard on G | Hold G to see kills, deaths and assists of both teams. | [`32cbbca`](https://github.com/betty2310/bangbang/commit/32cbbcad) |
| Full screen everywhere | Full screen stays on across the lobby, battles and results. | [`f36e967`](https://github.com/betty2310/bangbang/commit/f36e9678) |
| Held keys keep working | A held move key no longer stops after a respawn or a click on a skill button. | [`d09fe93`](https://github.com/betty2310/bangbang/commit/d09fe93b) |

<p align="center">
  <img src=".github/media/settings.jpg" width="49%" alt="Battle settings: quick cast, key binds and the out-of-range setting">
  <img src=".github/media/scoreboard.jpg" width="49%" alt="Scoreboard while G is held">
</p>

## Matches and bots

| Change | What players see | Commit |
|---|---|---|
| Bot difficulty | Each team picks **Thường**, **Khó** or **Ác mộng**. Harder bots aim better, decide faster, dodge wider and get +30% / +60% HP. In tests, Khó and Ác mộng bots won 16 of 16 matches against Thường bots. | [`6fd1ae7`](https://github.com/betty2310/bangbang/commit/6fd1ae70) |
| Enemy tanks block movement | You cannot drive through a living enemy tank. Allies do not block. | [`9b71496`](https://github.com/betty2310/bangbang/commit/9b714965) |
| Wait for everyone to load | The match waits while any player still makes progress, up to 120 s. | [`5e820b9`](https://github.com/betty2310/bangbang/commit/5e820b93) |
| Live loading panel | Each player card shows real load progress. A panel shows the percent, the step and who is still loading. | [`a17fe2c`](https://github.com/betty2310/bangbang/commit/a17fe2c2), [`3c4dd2f`](https://github.com/betty2310/bangbang/commit/3c4dd2f3) |
| Bomb escort | Deliver four carts to win. Each cart takes 25% off the enemy tower. | [`93204a5`](https://github.com/betty2310/bangbang/commit/93204a50) |
| Map 12 | Lava and rock are back. Spawns are no longer inside rock. | [`ee6ab11`](https://github.com/betty2310/bangbang/commit/ee6ab116) |
| Leave button | "Rời trận" shows in every room type. | [`7aba39c`](https://github.com/betty2310/bangbang/commit/7aba39ce) |
| Battle level badge | Phá trụ maps show each tank's battle level beside its life bar. | [`b9161b8`](https://github.com/betty2310/bangbang/commit/b9161b88) |
| 12 bug fixes | No more kicks after 5 minutes or 1 hour, no forfeit after a reconnect, no endless Sinh Tử draws, no frozen bots, no stuck mail or empty bag slots, no disconnect on a UI error. | [`c43dbef`](https://github.com/betty2310/bangbang/commit/c43dbef7), [`d09fe93`](https://github.com/betty2310/bangbang/commit/d09fe93b) |

<p align="center">
  <img src=".github/media/bot_difficulty.jpg" width="32%" alt="Create room form with bot difficulty for each team">
  <img src=".github/media/loading.jpg" width="66%" alt="Battle loading screen with the load panel">
</p>

## Lobby, account and shop

| Change | What players see | Commit |
|---|---|---|
| Mascot login and loading screens | Cat-in-tank mascot, show-password button, Caps Lock warning, connection steps, favicon and app icons. | [`59f76c6`](https://github.com/betty2310/bangbang/commit/59f76c64), [`2afcca7`](https://github.com/betty2310/bangbang/commit/2afcca77) |
| Chat | Tổng, Room, Team, Guild and private chat all work, in the lobby and in battle. | [`46a6bd6`](https://github.com/betty2310/bangbang/commit/46a6bd6e) |
| Sessions | Stay signed in for 7 days. A second tab offers to take over the account. Sign-up is closed; the admin creates accounts. | [`8b66391`](https://github.com/betty2310/bangbang/commit/8b663911) |
| Reconnects | The lobby stays during a reconnect. The "waiting for server" banner no longer flashes. | [`3d98a37`](https://github.com/betty2310/bangbang/commit/3d98a370), [`09a5be1`](https://github.com/betty2310/bangbang/commit/09a5be15) |
| Tank search | Search by tank or skin name, without accents, in any word order. | [`f2f4b17`](https://github.com/betty2310/bangbang/commit/f2f4b172) |
| Open all boxes | One click opens a box. "Mở tất cả" opens a whole stack; 96 boxes take 0.38 s instead of 1.8 s. | [`dfe4101`](https://github.com/betty2310/bangbang/commit/dfe41014) |
| Shop in a waiting room | Buy and open items while you wait for a match. | [`4625254`](https://github.com/betty2310/bangbang/commit/46252541) |
| Guild skills | All guild skills and research are open at max level. | [`2445648`](https://github.com/betty2310/bangbang/commit/24456487) |

<p align="center"><img src=".github/media/tank_search.jpg" width="70%" alt="Tank search: 'thach' finds Thạch Sanh and the skins Thạch Hầu and Thạch Thần"></p>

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
