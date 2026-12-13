//! The MPU region that guards the bottom of the stack. A frame smaller than
//! the guard can't step over it, so an overflow faults inside the guard before
//! the stack reaches anything else.

/// Bytes the guard covers, more than any frame in the firmware.
pub const GUARD_BYTES: u32 = 1024;

/// `MPU_RASR` for the guard: no access at any privilege, never executed,
/// enabled.
pub const GUARD_ATTRIBUTES: u32 = attributes(GUARD_BYTES);

/// `MPU_CTRL`: the MPU on, with the default memory map behind its regions for
/// privileged code.
pub const MPU_ENABLE: u32 = (1 << 2) | 1;

/// Where the guard starts: the lowest address the stack may use, rounded up to
/// a multiple of the guard's size, as the MPU requires.
pub const fn guard_base(stack_end: u32) -> u32 {
    stack_end.next_multiple_of(GUARD_BYTES)
}

/// Where the guard ends: the lowest address the stack can use with the guard
/// on.
pub const fn guard_top(stack_end: u32) -> u32 {
    guard_base(stack_end) + GUARD_BYTES
}

const fn attributes(bytes: u32) -> u32 {
    assert!(bytes.is_power_of_two() && bytes >= 32);
    // XN, then AP left at 0b000, then SIZE as log2(bytes) - 1, then ENABLE.
    (1 << 28) | ((bytes.trailing_zeros() - 1) << 1) | 1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn denies_every_access_to_1_kb() {
        assert_eq!(GUARD_ATTRIBUTES, 0x1000_0013);
        assert_eq!(attributes(32), 0x1000_0009);
    }

    #[test]
    fn starts_on_a_boundary_at_or_above_the_stack_end() {
        assert_eq!(guard_base(0x2000_0000), 0x2000_0000);
        assert_eq!(guard_base(0x2000_0004), 0x2000_0400);
        assert_eq!(guard_base(0x2000_03FF), 0x2000_0400);
    }

    #[test]
    fn ends_one_guard_above_its_base() {
        assert_eq!(guard_top(0x2000_0000), 0x2000_0400);
        assert_eq!(guard_top(0x2000_0004), 0x2000_0800);
    }
}
