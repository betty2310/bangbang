# bb_engine

The BangBang battle engine in Rust. It will replace the Python battle code of
`server/` one part at a time. Each part must give the same results as the Python
code it replaces, bit for bit, because packets, saved battles and battle journals
hold those results.

The Python server does not load this engine yet. Players see no change.

## Parts

| Part | File | Replaces |
| --- | --- | --- |
| Random generator | `src/rng.rs` | `random.Random` of CPython 3.13 (the arena generator) |
| Event queue | `src/events.rs` | `heapq` on `BattleArena.pending` |
| Decimal | `src/decimal.rs` | The `decimal` module, for the two contexts that the server uses |
| Combat math | `src/combat_math.rs` | `server/combat_math.py` |
| Geometry | `src/geometry.rs` | `server/combat_geometry.py`, `server/battle_map.py`, `server/native/geometry.cpp`, `math.dist`, `math.hypot` |
| Packets | `src/protocol.rs` | `server/combat_protocol.py`, `sixcube_server._frame`, `struct.pack` |
| Tables | `src/tables.rs` | `server/combat_data.py` (the caller passes the rows; the engine does not open SQLite) |

Each part has one Cargo feature. The `python` feature adds the PyO3 bindings that the
checks use. The parts have no clock, no sockets and no database access: the caller
passes each input.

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
All checks together take about 80 seconds.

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
