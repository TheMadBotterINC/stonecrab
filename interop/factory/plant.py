# SPDX-License-Identifier: Apache-2.0
"""A synthetic production line. One tick is a quarter second."""

from dataclasses import dataclass

HZ = 4
CYCLE = 8 * HZ
MODULUS = 1 << 16


@dataclass(frozen=True)
class Frame:
    """Wire values. All quantities are unsigned 16-bit integers."""

    boiler: tuple[int, ...]
    meter: tuple[int, ...]
    environment: tuple[int, ...]
    conveyor: tuple[int, ...]
    cnc: tuple[int, ...]
    motor: tuple[int, ...]


def triangle(tick: int, peak: int) -> int:
    """A smooth ramp from 0 to peak and back at one unit per tick."""
    return peak - abs(tick % (2 * peak) - peak)


def electrical(tick: int) -> tuple[int, int, int]:
    """Single-phase load at unity power factor. Return dV, dA and W."""
    voltage = 2390 + triangle(tick, 8)
    current = 410 + 4 * triangle(tick, CYCLE // 2)
    return voltage, current, voltage * current // 100


# Prefix sums let a replay jump to any tick without integrating from zero.
_ENERGY = [0]
for _tick in range(CYCLE):
    _ENERGY.append(_ENERGY[-1] + electrical(_tick)[2])


def frame(tick: int, fault_at: int | None = None) -> Frame:
    """Emit one shared sample, optionally flagging all sensors for one second."""
    cycle, phase = divmod(tick, CYCLE)
    seconds = tick // HZ
    count = tick % MODULUS
    status = int(fault_at is not None and fault_at <= tick < fault_at + HZ)
    load = 40 + 3 * triangle(tick, CYCLE // 2)
    running = int(phase < 6 * HZ)
    voltage, current, power = electrical(tick)
    # W ticks / (ticks per second * 36,000 J per 0.01 kWh).
    energy = (cycle * _ENERGY[-1] + _ENERGY[phase]) // (HZ * 36_000)
    return Frame(
        boiler=(850 + triangle(tick, 50), status, 40 + triangle(tick, 10),
                85 - triangle(tick, 25), count),
        meter=(voltage, status, current, power, energy % MODULUS),
        environment=(210 + triangle(tick, 20), status, 60 - triangle(tick, 15),
                     420 + triangle(tick, 150), count),
        conveyor=(running * (300 + triangle(tick, 12)), status,
                  running * int(phase % HZ == 0), running, count),
        cnc=(1200 + 8 * load, status, load, (seconds // 2) % MODULUS),
        motor=(90 + 2 * load, status, 450 + triangle(tick, 80), seconds % MODULUS),
    )
