# bb_engine

The BangBang battle engine in Rust. It will replace the Python battle code of
`server/` one part at a time. Each part must give the same results as the Python
code it replaces, bit for bit, because packets, saved battles and battle journals
hold those results.

The server uses the Python engine unless `BB_ENGINE=rust` is set. Then the Rust arena
runs the rooms that it has all the rules of, and the Python engine runs all other
rooms. See "The arena and `BB_ENGINE`".

## Parts

| Part | File | Replaces |
| --- | --- | --- |
| Random generator | `src/rng.rs` | `random.Random` of CPython 3.13 (the arena generator) |
| Event queue | `src/events.rs` | `heapq` on `BattleArena.pending` |
| Decimal | `src/decimal.rs` | The `decimal` module, for the two contexts that the server uses |
| Combat math | `src/combat_math.rs` | `server/combat_math.py` |
| Geometry | `src/geometry.rs` | `server/combat_geometry.py`, `server/battle_map.py`, `server/native/geometry.cpp`, `math.dist`, `math.hypot` |
| Navigation | `src/navigation.rs` | `Navigation` of `server/bot_ai.py`, with the hash and the iteration order of a CPython `frozenset` of points |
| Packets | `src/protocol.rs` | `server/combat_protocol.py`, `sixcube_server._frame`, `struct.pack` |
| Tables | `src/tables.rs` | `server/combat_data.py` (the caller passes the rows; the engine does not open SQLite) |
| Arena | `src/arena/` | `BattleArena` and `TankActions` of `server/battle_runtime.py`, `gundam_actions.py`, `map_objects.py`, `pk_rules.py`, `battle_entry.py`, `resume_packets` of `battle_persistence.py`, the bots of `bot_ai.py` with `bot_obstacles.py` and `bot_difficulty.py`, and the Bot V3 bots of `bot_elite.py`, `bot_teamwork.py`, `bot_pro_navigation.py`, `bot_execution.py` and `bot_engagement.py`, for the rooms below |

Each part has one Cargo feature. The `python` feature adds the PyO3 bindings that the
checks use. The parts have no clock, no sockets and no database access: the caller
passes each input.

## The arena and `BB_ENGINE`

`BB_ENGINE=python` (the default) uses `battle_runtime.BattleArena` for all rooms.
`BB_ENGINE=rust` uses the Rust arena for a shared room when all of these are true:

- the map is 4 or 34 (walls, ordinary obstacles, repair boxes and air drops only);
- each tank is a Gundam (10000019), at any level and strengthening level;
- each bot has the policy "Bot gốc" (`legacy`) or "Bot V3" (`elite_v1`), and no build
  (no guild, crystals or military rank of the bot setup). The two camps can have
  different policies. The three bot levels are in the engine. A Bot V3 bot that is off
  the walk grid and searches a route on its real 24 px steps keeps the open steps of
  each node until the map objects change, so its search does not stop the server;
- no player has a guild build or a booster build. Crystals and the military rank are in
  the engine.

For all other rooms, and when the library is not built, the server uses the Python
engine and writes the cause to the log. `server/rust_arena.py` makes this decision at
the start of a room. A room does not change its engine after its start.

The Rust arena replaces the Python `BattleArena` only. The Python `BattleService`
(`server/multiplayer_battle.py`) keeps the rooms, the clock, the mailboxes, SQLite and
the settlement. It gives the arena the time in each call.

The server reads the library from `BB_ENGINE_LIB`, or from `$CARGO_TARGET_DIR/release`,
or from `engine/target/release`.

The checkpoint text that a Rust arena writes to `multiplayer_matches.arena` is a short
summary, not the Python object graph. The server reads that column for no shared room.

## Build

Rust from <https://rustup.rs>. PyO3 0.30 needs Rust 1.85 or later; the engine was built and
checked with Rust 1.100 on Linux x86-64. A Windows build was not tried yet.

```sh
cd engine
cargo build --release
```

## Checks

Each check compares one part with the Python code on 100,000 random cases and prints
one result line. It stops with status 1 at a difference. Python 3.13 is necessary,
and the geometry check needs the C++ backend of the server in `server/native`.
All checks together take about 3.5 minutes.

`check_match.py` compares full matches. For each case it records a match with the
Python engine (`record_match.py`, without a browser), replays the journal with
`BB_ENGINE=rust`, and compares each packet that each player gets and each result that
the match writes to the database. Some cases are rooms that must use the Python engine.

To replay a journal of a real match with the Rust arena:

```sh
BB_ENGINE=rust python3 -I -B server/battle_replay.py JOURNAL.jsonl --database SAVE.sqlite3 --require-rust
```

```sh
cd engine
python3 -I -B checks/run_all.py
```

To run one check: `python3 -I -B checks/check_rng.py`. Add `-v` to see how many cases
reach each result of a function.

## Rules for a change

- Keep the order of arithmetic operations of the Python code. A different order can
  change the last bit of a float or the last digit of a decimal.
- Use `Context::COMBAT` (60 digits, half up) only for the functions of
  `combat_math.py`. All other battle code uses `Context::DEFAULT` (28 digits, half
  even), as Python does.
- Do not use `f64::mul_add` to join a multiplication and an addition.
- `gauss` and `sample` of the random generator use `sin`, `cos` and `ln` of the C
  library. The results are equal to CPython on Linux with glibc. Run the checks
  again on each new platform.
- Add cases to the check when you add a function, and break the function one time to
  see that the check finds the error.
