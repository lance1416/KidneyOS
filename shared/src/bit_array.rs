#[derive(Clone, Copy, Debug)]
pub struct BitArray<T>(pub T);

macro_rules! impl_bitarray {
    ({ $($t: ty),* } { $($v: ty),* }) => {
        $(
            impl BitArray<$t> {
                pub const fn get(&self, idx: usize) -> bool {
                    (self.0 >> idx & 1) != 0
                }
                // The shift amount `low` is always smaller than the bit width.
                #[allow(clippy::cast_possible_truncation)]
                pub const fn get_range(&self, low: usize, high: usize) -> $v {
                    let mask = ((1 << high - low) - 1 | 1 << high - low) << low;
                    (self.0 & mask) >> low as $v
                }

                pub const fn with(self, value: bool, idx: usize) -> Self {
                    BitArray((self.0 & !(1 << idx)) | (value as $t) << idx)
                }

                pub const fn with_range(self, value: $v, low: usize, high: usize) -> Self {
                    let mask = ((1 << high - low) - 1 | 1 << high - low) << low;
                    BitArray((self.0 & !mask) | (value as $t << low) & mask)
                }

                pub const fn load(self) -> $t { self.0 }
            }
        )*
    };
}

impl_bitarray!({u8, u16, u32, u64} {u8, u16, u32, u64});

#[macro_export]
macro_rules! bitfield {
    (
        $name: ident,
        $t: ty
        { $( ($r_t: ty, $r_name: ident, $r_low: literal, $r_high: literal) ),* $(,)? }
        { $( ($b_name: ident, $b_idx: literal) ),* $(,)? }
    ) => {
        #[derive(Clone, Copy, Debug)]
        pub struct $name(BitArray<$t>);

        impl $name {
            #[allow(dead_code)]
            pub const fn default() -> Self { Self(BitArray::<$t>(0)) }
            #[allow(dead_code)]
            pub const fn new(value: $t) -> Self { Self(BitArray::<$t>(value)) }
            #[allow(dead_code)]
            pub const fn load(self) -> $t { self.0.load() }

            $(
                $crate::__pastey::paste! {
                    // Intentional: the range is masked to fit in `$r_t`.
                    #[allow(dead_code, clippy::cast_possible_truncation)]
                    pub const fn $r_name(&self) -> $r_t { self.0.get_range($r_low, $r_high) as $r_t }
                    #[allow(dead_code)]
                    pub const fn [<with_ $r_name>](self, value: $r_t) -> Self {
                        Self(self.0.with_range(value as $t, $r_low, $r_high))
                    }
                }
            )*

            $(
                $crate::__pastey::paste! {
                    #[allow(dead_code)]
                    pub const fn $b_name(&self) -> bool { self.0.get($b_idx) }
                    #[allow(dead_code)]
                    pub const fn [<with_ $b_name>](self, value: bool) -> Self {
                        Self(self.0.with(value, $b_idx))
                    }
                }
            )*
        }
    };
}

#[cfg(test)]
mod tests {
    use super::BitArray;

    #[test]
    fn single_bits() {
        let bits = BitArray(0b1010_u8);
        assert!(!bits.get(0));
        assert!(bits.get(1));
        assert!(bits.get(3));
        assert!(!bits.get(7));
        assert_eq!(bits.with(true, 0).load(), 0b1011);
        assert_eq!(bits.with(false, 1).load(), 0b1000);
        assert_eq!(bits.with(true, 1).load(), 0b1010, "setting a set bit");
        assert_eq!(BitArray(0_u64).with(true, 63).load(), 1 << 63);
        assert!(BitArray(u64::MAX).get(63));
    }

    #[test]
    fn ranges_are_inclusive() {
        let bits = BitArray(0xABCD_u16);
        assert_eq!(bits.get_range(0, 3), 0xD);
        assert_eq!(bits.get_range(4, 11), 0xBC);
        assert_eq!(bits.get_range(12, 15), 0xA);
        assert_eq!(bits.get_range(0, 15), 0xABCD);
        assert_eq!(bits.with_range(0x5, 4, 7).load(), 0xAB5D);
        // Values wider than the range are cut to fit.
        assert_eq!(bits.with_range(0xFF, 0, 3).load(), 0xABCF);
        assert_eq!(BitArray(0_u32).with_range(0x3, 30, 31).load(), 0xC000_0000);
    }

    crate::bitfield!(
        Entry, u8
        { (u8, kind, 4, 6) }
        { (present, 0), (dirty, 7) }
    );

    #[test]
    fn bitfields() {
        let entry = Entry::default().with_present(true).with_kind(5);
        assert!(entry.present());
        assert!(!entry.dirty());
        assert_eq!(entry.kind(), 5);
        assert_eq!(entry.load(), 0b0101_0001);
        let entry = Entry::new(0xFF).with_kind(0);
        assert_eq!(entry.load(), 0b1000_1111);
        assert!(entry.dirty());
    }
}
