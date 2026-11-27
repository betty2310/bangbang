"""Compare the decimal arithmetic of bb_engine with the decimal module of Python.

Each case does one operation in the two contexts that the server uses: the default
context (28 digits, half even) and combat_math.CTX (60 digits, half up). The texts of
the results must be equal, which also compares the exponent and the sign of zero.
"""
import decimal
import math
import random
import sys
from decimal import Decimal
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))  # Also works with python3 -I.
import _engine

CASES = 100_000
CONTEXTS = ((28, 'ROUND_HALF_EVEN'), (60, 'ROUND_HALF_UP'))
MODES = ('ROUND_DOWN', 'ROUND_HALF_UP', 'ROUND_HALF_EVEN', 'ROUND_CEILING', 'ROUND_FLOOR')
# Values that battle code multiplies with, and values near a rounding limit.
CONSTANTS = ('0', '-0', '0.000', '1', '-1', '1.0', '1.000', '-1.00', '.5', '.25', '.75', '.8', '.95',
             '1.11', '6.66', '2.29', '300', '960', '0.001', '0.0005', '0.0015', '0.0025', '-0.0005',
             '1E+3', '1E-7', '5E-28', '9' * 28, '9' * 60, '9' * 61, '4.5', '5.5', '0.5', '-0.5', '1.5')


def number(source):
    """The text of a decimal of a kind that a battle can make."""
    kind = source.randrange(10)
    if kind == 0:
        return source.choice(CONSTANTS)
    if kind == 1:
        return str(source.randrange(-100_000, 100_000))                    # HP, power, armor.
    if kind == 2:
        return '%d.%03d' % (source.randrange(0, 200_000), source.randrange(1000))   # Quantized HP.
    if kind == 3:
        return '%s.%02d' % (source.choice(('', '0', '1', '2', '-')), source.randrange(100))  # Skill factors.
    if kind == 4:
        return repr(source.uniform(-2000, 2000))                           # D(str(float)).
    if kind == 5:
        return repr(source.uniform(0, 1) * 10.0 ** source.randrange(-30, 30))  # Also the 1e-05 form.
    digits = source.randrange(1, source.choice((8, 30, 62, 130)))
    text = ('-' if source.random() < .3 else '') + str(source.getrandbits(digits * 3 + 1))[:digits]
    if kind == 6:
        return text
    if kind == 7:
        point = source.randrange(len(text) + 1)
        return text[:point].replace('-', '-0') + '.' + text[point:] if point else '.' + text.lstrip('-')
    if kind == 8:
        # A value that ends in 5 or in 49...9 after the digits that the context keeps.
        return text + source.choice(('5', '50', '49', '51', '4' + '9' * 40, '5' + '0' * 40 + '1')) + 'E-%d' % source.randrange(80)
    return text + 'E%+d' % source.randrange(-60, 60)


def outcome(function):
    """The result of a call, or the name of the exception class that both sides share."""
    try:
        return function()
    except NotImplementedError:
        return 'unsupported'
    except ZeroDivisionError:
        return 'ZeroDivisionError'
    except ArithmeticError:
        return 'ArithmeticError'


def python_result(function):
    """As outcome(), and 'unsupported' for the results that the engine does not make."""
    try:
        result = function()
    except decimal.Overflow:
        return 'ArithmeticError'
    except decimal.DivisionByZero:
        return 'ZeroDivisionError'
    except decimal.InvalidOperation:
        return 'ArithmeticError'
    if isinstance(result, Decimal) and not result.is_finite():
        return 'unsupported'
    return str(result) if isinstance(result, Decimal) else result


def main():
    engine = _engine.load_engine()
    source = random.Random(20261127)
    failures, unsupported = [], 0
    operators = dict(add=lambda a, b: a + b, sub=lambda a, b: a - b, mul=lambda a, b: a * b, div=lambda a, b: a / b)
    for case in range(CASES):
        a, b = number(source), number(source)
        prec, mode = CONTEXTS[case % 2]
        context = decimal.Context(prec=prec, rounding=mode)
        kind = source.randrange(12)
        with decimal.localcontext(context):
            if kind < 5:
                name = source.choice(tuple(operators))
                label = f'{name}({a}, {b})'
                expected = python_result(lambda: operators[name](Decimal(a), Decimal(b)))
                actual = outcome(lambda: engine.dec_binary(name, a, b, prec, mode))
            elif kind == 5:
                n = source.choice((0, 1, 2, 3, 4, 5, 7, 12, 30, -1, -2, -3, source.randrange(-40, 200)))
                label = f'pow({a}, {n})'
                expected = python_result(lambda: Decimal(a) ** n)
                actual = outcome(lambda: engine.dec_pow(a, n, prec, mode))
            elif kind == 6:
                exponent, how = source.choice((-3, -3, -3, 0, -1, 2, -40, source.randrange(-70, 10))), source.choice(MODES)
                label = f'quantize({a}, {exponent}, {how})'
                expected = python_result(lambda: Decimal(a).quantize(Decimal((0, (1,), exponent)), rounding=how))
                actual = outcome(lambda: engine.dec_quantize(a, exponent, how, prec, mode))
            elif kind == 7:
                how = source.choice(MODES)
                label = f'to_integral_value({a}, {how})'
                expected = python_result(lambda: Decimal(a).to_integral_value(rounding=how))
                actual = outcome(lambda: engine.dec_to_integral(a, how))
            elif kind == 8:
                # Numbers that are equal with different exponents must compare as equal.
                if source.random() < .3:
                    b = str(Decimal(a) * Decimal('1.' + '0' * source.randrange(1, 6))) if source.random() < .5 else a
                x, y = Decimal(a), Decimal(b)
                label = f'compare and max/min({a}, {b})'
                expected = ((x > y) - (x < y), (str(max(x, y)), str(min(x, y))))
                actual = (engine.dec_compare(a, b), engine.dec_max_min(a, b))
            elif kind == 9:
                how = source.choice(('int', 'ceil', 'floor'))
                label = f'{how}({a})'
                expected = str(dict(int=int, ceil=math.ceil, floor=math.floor)[how](Decimal(a)))
                actual = outcome(lambda: engine.dec_int(a, how))
            elif kind == 10:
                label = f'str, neg and float({a})'
                expected = (str(Decimal(a)), python_result(lambda: -Decimal(a)), repr(float(Decimal(a))))
                actual = (engine.dec_parse(a), outcome(lambda: engine.dec_neg(a, prec, mode)), repr(engine.dec_float(a)))
            else:
                if source.random() < .3:
                    # Floats in the middle of two decimals with the same number of digits.
                    x = source.randrange(2**52, 2**53) * 2.0 ** source.randrange(-12, 4)
                else:
                    x = float(a) if source.random() < .7 else source.choice((0.0, -0.0, 1e16, 1e15, 9999999999999998.0, 1e-4, 1e-5, 5e-324, 1.7976931348623157e308, 123456789012345680.0, 0.1, 100.0, -2.5e-7))
                label = f'float_repr({x!r})'
                expected, actual = repr(x), engine.float_repr(x)
        if actual == 'unsupported' and expected in ('unsupported', 'ArithmeticError'):
            # Infinity, or a number outside the exponent range: Python gives Infinity or
            # raises, and the engine stops with an error. A battle does not make them.
            unsupported += 1
        elif expected != actual:
            failures.append(f'{label} in context {prec} {mode}: Python {expected!r}, Rust {actual!r}')
    _engine.report(f'decimal ({unsupported} cases outside the supported range)', CASES, failures)


if __name__ == '__main__':
    sys.exit(main())
