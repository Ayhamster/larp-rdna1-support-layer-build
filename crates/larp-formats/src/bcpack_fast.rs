//! The ordinary stream path uses fast-bcpack. Use LARP's decoder for
//! alternate tables, the old BC7 layout and rejected chunks. In particular
//! reserved control bits and valid prefixes of malformed BC6H/7 blocks have
//! to behave exactly as before, including which bytes have been written.
//! Like VODKA #470, keep the scalar decoder as the cache identity. Parity
//! tests pin both files and the dependency version. If output changes,
//! advance the store identity instead of reusing the old blocks.

#[path = "bcpack.rs"]
mod reference;
pub use reference::{Error, IDENTITY, TABLES_SIZE, old_bc7_reading};
use std::sync::atomic::{AtomicU8, Ordering};
const BUILTIN: &[u8] = IDENTITY[1];
// BC1 and BC3 through BC7. Never accept new formats incidentally if the
// accelerator adds support before the reference decoder does.
const CODECS: u8 = 0b1111_1010;

pub struct Tables {
    fast: Option<fast_bcpack::Tables>,
    original: reference::Tables,
    accelerated: AtomicU8,
}

impl Tables {
    pub fn builtin() -> Result<Self, Error> {
        Self::parse(BUILTIN)
    }

    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        Self::parse_with(bytes, old_bc7_reading())
    }

    pub fn parse_with(bytes: &[u8], old_bc7: bool) -> Result<Self, Error> {
        let original = reference::Tables::parse_with(bytes, old_bc7)?;
        let fast = if !old_bc7 && bytes == BUILTIN {
            fast_bcpack::Tables::parse(bytes).ok()
        } else {
            None
        };
        Ok(Self { original, accelerated: AtomicU8::new(if fast.is_some() { CODECS } else { 0 }), fast })
    }

    /// Start with the scalar path until tune has verified this host.
    pub fn adaptive() -> Result<Self, Error> {
        let this = Self::builtin()?;
        this.accelerated.store(0, Ordering::Relaxed);
        Ok(this)
    }

    /// Reference mode skips both construction and use of the SIMD tables.
    pub fn baseline() -> Result<Self, Error> {
        Ok(Self { original: reference::Tables::builtin()?, fast: None, accelerated: AtomicU8::new(0) })
    }
    /// Compare the two decoders on deterministic, valid chunks. Run on a
    /// background worker at startup. No title data or render threads involved.
    /// The mask only selects between equivalent implementations. Updating it
    /// does not affect the lifetime of the tables or cache identity.
    pub fn tune(&self, mut report: impl FnMut(u8, u64, u64, bool)) {
        use fast_bcpack::format::Mode::*;
        use std::time::Instant;
        let Some(fast) = self.fast.as_ref() else { return };
        let mut mask = 0u8;
        for mode in [Bc1, Bc3, Bc4, Bc5, Bc6h, Bc7] {
            let bc = mode.codec() / 4;
            let size = 64 << 10;
            let blocks = size / mode.block_bytes();
            let (source, _) = fast_bcpack::encode::synthetic(mode, 0x5700 + u64::from(bc), blocks, 1024, fast);
            let mut output = [vec![0; size], vec![0; size]];
            let mut samples = [[0u64; 5]; 2];
            let mut valid = true;
            for round in 0..6 {
                for i in [round % 2, 1 - round % 2] {
                    let start = Instant::now();
                    valid &= if i == 0 {
                        reference::decode(bc, &source, &mut output[0], &self.original).is_ok()
                    } else {
                        fast_bcpack::decode(bc, &source, &mut output[1], fast).is_ok()
                    };
                    if round > 0 {
                        samples[i][round - 1] = start.elapsed().as_nanos() as u64;
                    }
                }
                valid &= output[0] == output[1];
                if !valid { break; }
            }
            for times in &mut samples { times.sort_unstable(); }
            let (scalar, simd) = (samples[0][2], samples[1][2]);
            let use_fast = prefer_accelerated(valid, scalar, simd);
            if use_fast { mask |= 1 << bc; }
            report(bc, scalar, simd, use_fast);
        }
        self.accelerated.store(mask, Ordering::Relaxed);
    }
}

// Require a margin above timing noise. Fall back on a coarse timer or
// a single differing byte, even if the other implementation was faster.
fn prefer_accelerated(valid: bool, scalar: u64, accelerated: u64) -> bool {
    valid && accelerated > 0 && accelerated < scalar.saturating_sub(scalar / 20)
}

#[test]
fn decoder_selection_requires_both_parity_and_a_clear_gain() {
    assert!(!prefer_accelerated(false, 1000, 100));
    assert!(!prefer_accelerated(true, 1000, 0));
    assert!(!prefer_accelerated(true, 1000, 960));
    assert!(!prefer_accelerated(true, 1000, 1200));
    assert!(prefer_accelerated(true, 1000, 900));
    let mut bytes = [0x66; 16];
    let tables = Tables::parse_with(BUILTIN, false).unwrap();
    for mode in [0, 2, 8, 32, 255] {
        assert!(decode(mode, &[0; 64], &mut bytes, &tables).is_err());
        assert_eq!(bytes, [0x66; 16]);
    }
}

#[test]
fn calibration_covers_each_codec_once_and_preserves_the_legacy_path() {
    let t = Tables::adaptive().unwrap();
    assert_eq!(t.accelerated.load(Ordering::Relaxed), 0);
    let mut seen = 0u8;
    let mut chosen = 0u8;
    t.tune(|bc, _, _, fast| {
        assert_eq!(seen & (1 << bc), 0);
        seen |= 1 << bc;
        if fast { chosen |= 1 << bc; }
    });
    assert_eq!(seen, CODECS);
    assert_eq!(t.accelerated.load(Ordering::Relaxed), chosen);
    let legacy = Tables::parse_with(BUILTIN, true).unwrap();
    legacy.tune(|_, _, _, _| panic!("legacy BC7 cannot use the new tables"));
    assert_eq!(legacy.accelerated.load(Ordering::Relaxed), 0);

}

pub fn decode(bc: u8, src: &[u8], dst: &mut [u8], tables: &Tables) -> Result<(), Error> {
    if bc < 8 && tables.accelerated.load(Ordering::Relaxed) & (1 << bc) != 0
        && let Some(fast) = &tables.fast
        && fast_bcpack::decode(bc, src, dst, fast).is_ok()
    {
        return Ok(());
    }
    // The fast decoder promises the destination is untouched on failure.
    reference::decode(bc, src, dst, &tables.original)
}

#[cfg(test)]
#[path = "bcpack_parity.rs"]
mod parity;
