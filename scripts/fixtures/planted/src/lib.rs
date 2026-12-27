//! Planted faults: see `Cargo.toml`.
#![forbid(unsafe_code)]

/// Has a test, so cargo-mutants must report its mutants caught.
pub fn tested(a: u8, b: u8) -> bool {
    a < b
}

/// Has no test, so cargo-mutants must report its mutants missed.
pub fn untested(a: u8, b: u8) -> bool {
    a < b
}

#[cfg(test)]
mod tests {
    #[test]
    fn less_is_less() {
        assert!(super::tested(1, 2));
        assert!(!super::tested(2, 2));
        assert!(!super::tested(3, 2));
    }
}

#[cfg(kani)]
mod proofs {
    /// False for `u8::MAX` alone, so Kani must fail it, and a check that only
    /// tried a few examples would not.
    #[kani::proof]
    fn planted_fault() {
        let n: u8 = kani::any();
        assert!(n < u8::MAX);
    }
}
