# Prints the control loop's latest attitude. blackbox.resc runs it from
# `runMacro $attitude`.
#
# The fields are ATTITUDE's in order: a count that is odd mid-write and counts
# writes when halved, then roll, pitch and yaw as f32 bits, then the filter's
# resets.

import math
import struct

bus = monitor.Machine.SystemBus
base = bus.GetSymbolAddress("ATTITUDE")


def word(index):
    return int(bus.ReadDoubleWord(base + 4 * index))


def degrees(index):
    return math.degrees(struct.unpack("<f", struct.pack("<I", word(index)))[0])


# A paused machine can stop mid-write, and no retry gets past that.
for attempt in range(10):
    before = word(0)
    roll, pitch, yaw = degrees(1), degrees(2), degrees(3)
    if before % 2 == 0 and word(0) == before:
        print("updates %d, roll %.2f deg, pitch %.2f deg, yaw %.2f deg, resets %d"
              % (before // 2, roll, pitch, yaw, word(4)))
        break
else:
    print("ATTITUDE is mid-write; run the machine on and try again")
