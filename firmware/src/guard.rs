//! The MPU region that guards the bottom of the stack. A push into it faults
//! on that instruction, before the stack reaches anything else.

/// Bytes the guard covers: the MPU's smallest region.
pub const GUARD_BYTES: u32 = 32;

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

const fn attributes(bytes: u32) -> u32 {
    assert!(bytes.is_power_of_two() && bytes >= 32);
    // XN, then AP left at 0b000, then SIZE as log2(bytes) - 1, then ENABLE.
    (1 << 28) | ((bytes.trailing_zeros() - 1) << 1) | 1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn denies_every_access_to_32_bytes() {
        assert_eq!(GUARD_ATTRIBUTES, 0x1000_0009);
        assert_eq!(attributes(1024), 0x1000_0013);
    }

    #[test]
    fn starts_on_a_boundary_at_or_above_the_stack_end() {
        assert_eq!(guard_base(0x2000_0000), 0x2000_0000);
        assert_eq!(guard_base(0x2000_0004), 0x2000_0020);
        assert_eq!(guard_base(0x2000_001F), 0x2000_0020);
    }
}
