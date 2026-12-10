# Prints why the last run stopped, as boot found the record and reset flags.
# blackbox.resc runs this script from `runMacro $boot`.
#
# The fields are BOOT's in order: the stop's code, RCC_CSR's reset flags, then
# the fault record's 26 words as boot read them. firmware/src/record.rs lays
# the record out.

import struct

bus = monitor.Machine.SystemBus
base = bus.GetSymbolAddress("BOOT")


def word(index):
    return int(bus.ReadDoubleWord(base + 4 * index))


record = [word(2 + i) for i in range(26)]
# A fault keeps its exception number where a panic keeps its file name.
EXCEPTION = FILE = 17
flags = word(1)
names = [(25, "brown-out"), (26, "pin"), (27, "power-on"), (28, "software"),
         (29, "watchdog"), (30, "window watchdog"), (31, "low-power")]
print("reset flags: %s" % (", ".join(n for b, n in names if flags >> b & 1) or "none"))


def degrees(bits):
    return struct.unpack("<f", struct.pack("<I", bits))[0] * 57.29578


def context():
    text = "ticks %d" % record[2]
    if record[3] == 1:
        text += ", attitude after %d updates: roll %.2f, pitch %.2f, yaw %.2f deg" % (
            record[4], degrees(record[5]), degrees(record[6]), degrees(record[7]))
    else:
        text += ", attitude mid-write"
    return text


stop = word(0)
detail = record[8:17]
if stop == 0:
    print("last stop: none recorded (power-on)")
elif stop == 1:
    print("last stop: no handler ran (watchdog, lockup, reset pin or probe)")
elif stop == 2:
    print("last stop: fault in exception %d, CFSR 0x%08X, HFSR 0x%08X, MMFAR 0x%08X, BFAR 0x%08X, SP 0x%08X"
          % tuple([record[EXCEPTION]] + detail[:5]))
    if detail[5] == 1:
        print("  stacked PC 0x%08X, LR 0x%08X, xPSR 0x%08X" % tuple(detail[6:9]))
    else:
        print("  stacked frame outside the stack, so not read")
    print("  " + context())
elif stop == 3:
    name = b"".join(struct.pack("<I", w) for w in record[FILE:FILE + 8])[:detail[2]]
    print("last stop: panic at %s:%d:%d" % (name.decode("utf-8", "replace"), detail[0], detail[1]))
    print("  " + context())
