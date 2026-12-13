# SPDX-License-Identifier: Apache-2.0

import unittest

from plant import CYCLE, HZ, MODULUS, Frame, frame


class ProductionLine(unittest.TestCase):
    def test_startup_and_repeatability(self):
        start = Frame(
            boiler=(850, 0, 40, 85, 0),
            meter=(2390, 0, 410, 9799, 0),
            environment=(210, 0, 60, 420, 0),
            conveyor=(300, 0, 1, 1, 0),
            cnc=(1520, 0, 40, 0),
            motor=(170, 0, 450, 0),
        )
        self.assertEqual(frame(0), start)
        self.assertNotEqual(frame(HZ), start)
        self.assertEqual(frame(0), start)

    def test_meter_integrates_actual_load_and_conveyor_stops(self):
        total = 0
        for tick in range(3 * CYCLE):
            sample = frame(tick)
            voltage, _, current, watts, energy = sample.meter
            self.assertEqual(watts, voltage * current // 100)
            self.assertEqual(energy, total // (36_000 * HZ))
            total += watts
            speed, _, proximity, running, _ = sample.conveyor
            self.assertEqual(bool(running), tick % CYCLE < 6 * HZ)
            self.assertEqual(bool(speed), bool(running))
            self.assertFalse(proximity and not running)
        self.assertGreater(energy, 0)

    def test_status_fault_does_not_change_signal(self):
        for tick in range(4 * HZ):
            good = frame(tick)
            fault = frame(tick, 2 * HZ)
            for name, values in vars(fault).items():
                expected = list(getattr(good, name))
                expected[1] = int(2 * HZ <= tick < 3 * HZ)
                self.assertEqual(values, tuple(expected), name)

    def test_long_runs_stay_encodable(self):
        for tick in (MODULUS - 1, MODULUS, MODULUS * HZ, 10**15):
            for signals in vars(frame(tick)).values():
                for value in signals:
                    self.assertIn(value, range(MODULUS))
        self.assertEqual(frame(MODULUS).boiler[-1], 0)
        self.assertEqual(frame(MODULUS * HZ).motor[-1], 0)
