"""Compare the template tables of bb_engine with server/combat_data.py.

The check loads each template table of the sample save into the engine, with the same
rows that the Python server uses, and compares row lookups, tank stats and buff effect
types. A lookup that Python refuses must be refused by the engine too.
"""
import random
import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))  # Also works with python3 -I.
import _engine

CASES = 100_000
SYNTHETIC_CASES = 20_000
LAST_ROW_WINS = ('SkillTemplate_table.xml', 'BulletExhibit_table.xml')
# str.isdigit() is also true for characters such as '②', which int() refuses.
PLAIN_INTEGER = re.compile(r'-?[0-9]+')


def is_integer(text):
    return PLAIN_INTEGER.fullmatch(text) is not None


def outcome(function):
    try:
        return function()
    except ValueError as error:
        text = str(error)
        return 'missing' if text.startswith('Missing') else 'ambiguous' if text.startswith('Ambiguous') else 'ValueError'


def synthetic(engine, combat_data, source, failures):
    """Small tables made here and read through the lookup code of combat_data.py.

    They have what the sample save does not have: a row without a field, fields in a
    different order in each row, a stat that is not an integer, and a tank row without
    a stat, which tank_stats then adds at the end of the row.
    """
    names = ('TankUpTemplate_table.xml', 'TankStrengthenTemplate_table.xml', 'SkillTemplate_table.xml',
             'BulletExhibit_table.xml', 'BuffTemplate_table.xml')
    keys = ('nTankId', 'nLevel', 'nTankLevel', 'nBuffId')
    stats = ('iHp', 'iAttack', 'iEgAtk', 'nHpValue', 'nAttackValue')
    original, cases = combat_data._rows, 0
    try:
        while cases < SYNTHETIC_CASES:
            tables = {}
            for name in names:
                rows = []
                for _ in range(source.randrange(1, 10)):
                    row = {}
                    for field in source.sample(keys + stats, len(keys + stats)):
                        if field in keys and source.random() < .9:
                            row[field] = str(source.randrange(1, 4))
                        elif field in stats and source.random() < .75:
                            row[field] = source.choice((str(source.randrange(-50, 9000)), ' 12 ', '+7', '1.5', 'x', ''))
                    row['nEffectType'] = str(source.randrange(1, 6))
                    row.setdefault('sName', source.choice(('Kirito', 'Thạch Thần', '')))
                    rows.append(row)
                tables[name] = combat_data._TableRows(rows)
            combat_data._rows = lambda filename, database: tables[filename]
            combat_data._matching_row.cache_clear()
            ours = engine.Tables()
            for name, rows in tables.items():
                ours.load(name, [list(row.items()) for row in rows])
            for _ in range(40):
                cases += 1
                kind = source.randrange(10)
                if kind < 5:
                    name = source.choice(names)
                    lookup = {field: source.randrange(1, 4) for field in source.sample(keys, source.choice((0, 1, 1, 2, 3)))}
                    label = f'table_row({name!r}, {lookup}) of {list(tables[name])}'
                    expected = outcome(lambda: list(combat_data.table_row(name, **lookup).items()))
                    actual = outcome(lambda: ours.row(name, [(k, str(v)) for k, v in sorted(lookup.items())]))
                elif kind < 9:
                    args = (source.randrange(1, 4), source.randrange(1, 4), source.choice((0, 1, 2, 3)))
                    label = f'tank_stats{args} of {[list(tables[name]) for name in names[:2]]}'
                    expected = outcome(lambda: list(combat_data.tank_stats(*args).items()))
                    actual = outcome(lambda: ours.tank_stats(*args))
                else:
                    templates = [source.randrange(1, 5) for _ in range(source.randrange(0, 4))]
                    label = f'active_buff_effect_types({templates}) of {list(tables[names[4]])}'
                    expected = outcome(lambda: sorted(combat_data.active_buff_effect_types(templates)))
                    actual = outcome(lambda: ours.buff_effect_types(templates))
                if expected != actual:
                    failures.append(f'{label}: Python {str(expected)[:300]!r}, Rust {str(actual)[:300]!r}')
    finally:
        combat_data._rows = original
        combat_data._matching_row.cache_clear()
    return cases


def main():
    engine = _engine.load_engine()
    _engine.use_server_code()
    import combat_data
    import storage

    database = str(storage.database_path())
    with storage.connection() as db:
        names = [record[0] for record in db.execute('SELECT filename FROM template_sources ORDER BY filename')]
    # The rows that table_row reads: the SQLite rows with the World Boss changes.
    tables = {name: combat_data._rows(name, database) for name in names}
    ours = engine.Tables()
    for name, rows in tables.items():
        ours.load(name, [list(row.items()) for row in rows])

    source = random.Random(20261127)
    failures, counts = [], {}
    # The fields of each table that have an integer value in each row: the ID fields.
    id_fields = {}
    for name, rows in tables.items():
        fields = [f for f in (rows[0] if rows else {}) if all(is_integer(row.get(f, '')) for row in rows)]
        id_fields[name] = fields
    usable = [name for name in names if tables[name] and id_fields[name]]
    # The fields that name one row: battle code reads a row by such a field. In the two
    # tables where the last row wins, a field that has few duplicates is such a field.
    unique_fields = {}
    for name in usable:
        limit = len(tables[name]) * (.8 if name in LAST_ROW_WINS else 1)
        unique_fields[name] = [f for f in id_fields[name] if len({row[f] for row in tables[name]}) >= limit]
    # The tables that battle code reads get half of the cases.
    battle = [name for name in usable if name.split('Template')[0] in
              ('Buff', 'Skill', 'AINpc', 'TankUp', 'AINpcArms', 'TankBase', 'Npc', 'AINpcLevel', 'TankStrengthen', 'Map',
               'Effect', 'BattleExp')] + [name for name in LAST_ROW_WINS if name in usable]

    def compare(label, expected, actual, kind=None):
        kind = kind or (expected if isinstance(expected, str) else 'row')
        counts[kind] = counts.get(kind, 0) + 1
        if expected != actual:
            failures.append(f'{label}: Python {str(expected)[:300]!r}, Rust {str(actual)[:300]!r}')

    # The Python server keeps 16 tables in memory. The cases are in the order of their
    # table, so that Python does not read a table from SQLite again for each case.
    kinds = sorted(source.randrange(20) for _ in range(CASES))
    lookups = sorted(source.choice(battle if source.random() < .5 else usable) for kind in kinds if kind < 16)
    for case, kind in enumerate(kinds):
        if kind < 16:
            name = lookups[case]
            rows = tables[name]
            row = source.choice(rows)
            if unique_fields[name] and source.random() < .6:
                fields = [source.choice(unique_fields[name])]
                if source.random() < .3:
                    fields.append(source.choice(id_fields[name]))
            else:
                count = source.choice((1, 2, 2, 3, 3))
                fields = source.sample(id_fields[name], min(count, len(id_fields[name])))
            fields = list(dict.fromkeys(fields))
            if source.random() < .1:
                fields.append(source.choice(list(row)))            # A field with text.
            keys = {}
            for field in fields:
                value = row.get(field)
                roll = source.random()
                if value is None or roll < .08:
                    value = str(source.randrange(0, 10**7))        # Mostly a missing row.
                elif roll < .12:
                    value = source.choice(rows).get(field, '0')    # A value of another row.
                # Battle code passes integers; str(int) must be the text of the table.
                keys[field] = int(value) if is_integer(value) and str(int(value)) == value and source.random() < .8 else value
            if source.random() < .02:
                keys['noSuchField'] = 1
            if source.random() < .01:
                name = 'NoSuchTable.xml'
            label = f'table_row({name!r}, {keys})'
            expected = outcome(lambda: list(combat_data.table_row(name, **keys).items()))
            # Python sorts the keys; the first key selects the index.
            actual = outcome(lambda: ours.row(name, [(k, str(v)) for k, v in sorted(keys.items())]))
            if not isinstance(expected, str) and name in LAST_ROW_WINS:
                matches = [row for row in rows if all(row.get(k) == str(v) for k, v in keys.items())]
                if len(matches) > 1:
                    compare(label, expected, actual, 'the last of two or more rows')
                    continue
        elif kind < 19:
            row = source.choice(tables['TankUpTemplate_table.xml'])
            tank, level = int(row['nTankId']), int(row['nLevel'])
            strength = 0
            if source.random() < .7:
                levels = [r for r in tables['TankStrengthenTemplate_table.xml'] if r['nTankId'] == row['nTankId'] and r['nTankLevel'] == row['nLevel']]
                strength = int(source.choice(levels)['nLevel']) if levels and source.random() < .9 else source.randrange(1, 40)
            if source.random() < .05:
                level += 500
            label = f'tank_stats({tank}, {level}, {strength})'
            expected = outcome(lambda: list(combat_data.tank_stats(tank, level, strength).items()))
            actual = outcome(lambda: ours.tank_stats(tank, level, strength))
        else:
            buffs = tables['BuffTemplate_table.xml']
            templates = [int(source.choice(buffs)['nBuffId']) for _ in range(source.choice((0, 1, 3, 8, 20)))]
            if source.random() < .1:
                templates.append(99_999_999)
            label = f'active_buff_effect_types({templates})'
            expected = outcome(lambda: sorted(combat_data.active_buff_effect_types(templates)))
            actual = outcome(lambda: ours.buff_effect_types(templates))
        compare(label, expected, actual)

    # int() of each table value: the engine must read each integer that Python reads,
    # and must not read a text that Python refuses.
    # int() of each table value. The engine reads plain ASCII digits with an optional
    # sign and spaces, in the i64 range. Python also reads other forms, such as the
    # full-width digit '１'. The engine refuses those, which is safe only in a field
    # that holds text, so such a value in a field of integers is a failure.
    values, text_only = set(), 0
    for name, rows in tables.items():
        integer_fields = set(id_fields[name])
        for row in rows:
            for field, value in row.items():
                try:
                    expected = int(value)
                except ValueError:
                    expected = None
                actual = engine.table_int(value)
                values.add(value)
                if expected == actual:
                    continue
                if actual is None and field not in integer_fields:
                    text_only += 1
                else:
                    failures.append(f'{name} {field}: int({value!r}) is {expected!r} in Python, {actual!r} in Rust')
    for value, expected in (('', None), (' 12 ', 12), ('+7', 7), ('-0', 0), ('0x10', None), ('1.0', None), ('1e3', None),
                            ('--1', None), ('-', None), ('\t5\n', 5), ('②', None), (str(2**63 - 1), 2**63 - 1),
                            (str(-2**63), -2**63), ('1_000', None), ('１２', None), (str(2**63), None)):
        if engine.table_int(value) != expected:
            failures.append(f'table_int({value!r}): expected {expected!r}, Rust {engine.table_int(value)!r}')
    synthetic_cases = synthetic(engine, combat_data, source, failures)

    if '-v' in sys.argv:
        print('lookup results:', dict(sorted(counts.items())))
    rows = sum(len(rows) for rows in tables.values())
    _engine.report(f'tables ({len(tables)} tables, {rows} rows, {len(values)} different values, {text_only} text values '
                   f'that only Python reads as an integer, {synthetic_cases} cases on generated tables)', CASES, failures)


if __name__ == '__main__':
    sys.exit(main())
