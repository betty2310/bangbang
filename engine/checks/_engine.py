"""Shared setup for the checks: load the built engine and the Python server code.

Each check compares one part of the Rust engine with the Python code it replaces,
on many random inputs, and exits with status 1 at the first difference.

Build first, from engine/:
    cargo build --release
The checks read the library from $CARGO_TARGET_DIR/release or engine/target/release.
BB_ENGINE_LIB names another file.
"""
import importlib.machinery
import importlib.util
import os
import sys
from pathlib import Path

ENGINE = Path(__file__).resolve().parents[1]
REPO = ENGINE.parent
SERVER = REPO / 'server'


def load_engine():
    """Import the bb_engine extension module from the cargo output directory."""
    target = Path(os.environ.get('CARGO_TARGET_DIR', ENGINE / 'target'))
    names = ('libbb_engine.so', 'bb_engine.dll', 'libbb_engine.dylib')
    library = os.environ.get('BB_ENGINE_LIB')
    path = Path(library) if library else next(
        (target / 'release' / name for name in names if (target / 'release' / name).is_file()), None)
    if path is None or not path.is_file():
        sys.exit('bb_engine is not built. Run "cargo build --release" in engine/ first.')
    loader = importlib.machinery.ExtensionFileLoader('bb_engine', str(path))
    spec = importlib.util.spec_from_loader('bb_engine', loader)
    module = importlib.util.module_from_spec(spec)
    loader.exec_module(module)
    return module


def use_server_code():
    """Make `import combat_math` and the other server modules work, on the sample save."""
    os.environ.setdefault('BB_DATABASE', str(REPO / 'data' / 'bangbang.sqlite3'))
    if str(SERVER) not in sys.path:
        sys.path.insert(0, str(SERVER))


def report(name, cases, failures):
    """Print one result line and exit with status 1 when a case failed."""
    if failures:
        print(f'{name}: FAILED, {len(failures)} of {cases} cases differ. First cases:')
        for failure in failures[:5]:
            print('  ', failure)
        sys.exit(1)
    print(f'{name}: OK, {cases} cases equal')
