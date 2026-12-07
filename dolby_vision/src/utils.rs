use anyhow::{Context, Result, ensure};
use bitvec_helpers::{
    bitstream_io_reader::BsIoSliceReader, bitstream_io_writer::BitstreamIoWriter,
};
#[cfg(feature = "serde")]
use {
    bitvec::prelude::*,
    serde::{Serialize, ser::Serializer},
};

pub const ST2084_Y_MAX: f64 = 10000.0;
pub const ST2084_M1: f64 = 2610.0 / 16384.0;
pub const ST2084_M2: f64 = (2523.0 / 4096.0) * 128.0;
pub const ST2084_C1: f64 = 3424.0 / 4096.0;
pub const ST2084_C2: f64 = (2413.0 / 4096.0) * 32.0;
pub const ST2084_C3: f64 = (2392.0 / 4096.0) * 32.0;

#[inline(always)]
pub fn pq_to_nits(x: f64) -> f64 {
    if x > 0.0 {
        let xpow = x.powf(1.0 / ST2084_M2);
        let num = (xpow - ST2084_C1).max(0.0);
        let den = (ST2084_C2 - ST2084_C3 * xpow).max(f64::NEG_INFINITY);

        (num / den).powf(1.0 / ST2084_M1) * ST2084_Y_MAX
    } else {
        0.0
    }
}

/// Helper function to calculate PQ codes from nits (cd/m2) values
#[inline(always)]
pub fn nits_to_pq(nits: f64) -> f64 {
    let y = nits / ST2084_Y_MAX;

    ((ST2084_C1 + ST2084_C2 * y.powf(ST2084_M1)) / (1.0 + ST2084_C3 * y.powf(ST2084_M1)))
        .powf(ST2084_M2)
}

/// Helper function to calculate PQ codes from nits (cd/m2) values, as 12 bit integer
#[inline(always)]
pub fn nits_to_pq_12_bit<T: Into<f64>>(nits: T) -> u16 {
    (nits_to_pq(nits.into()) * 4095.0).round() as u16
}

/// Copied from hevc_parser for convenience, and to avoid a dependency
/// Unescapes a byte slice from annexb.
/// Allocates a new Vec.
pub fn clear_start_code_emulation_prevention_3_byte(data: &[u8]) -> Vec<u8> {
    let len = data.len();

    if len > 2 {
        let mut unescaped_bytes: Vec<u8> = Vec::with_capacity(len);
        unescaped_bytes.push(data[0]);
        unescaped_bytes.push(data[1]);

        for i in 2..len {
            if !(data[i - 2] == 0 && data[i - 1] == 0 && data[i] == 3) {
                unescaped_bytes.push(data[i]);
            }
        }

        unescaped_bytes
    } else {
        data.to_owned()
    }
}

/// Reads an unsigned Exp-Golomb code, `ue(v)`.
///
/// A code of 64 or more leading zero bits states a value no `u64` holds (2^64 - 1 or more), so it
/// is refused. `BsIoSliceReader::read_ue` reads one of exactly 64 as `1 << 64`, which overflows (a
/// panic in a build with overflow checks, a wrong value without).
pub(crate) fn read_ue(reader: &mut BsIoSliceReader) -> Result<u64> {
    let mut leading_zero_bits = 0u32;
    while !reader.read_bit()? {
        leading_zero_bits += 1;
        ensure!(
            leading_zero_bits < 64,
            "ue(v) with 64 or more leading zero bits states a value past 64 bits"
        );
    }

    if leading_zero_bits == 0 {
        return Ok(0);
    }

    // At most 63 leading zero bits: 2^63 - 1 plus a 63-bit suffix fits.
    let suffix: u64 = reader.read_var(leading_zero_bits)?;
    Ok((1u64 << leading_zero_bits) - 1 + suffix)
}

/// Reads a signed Exp-Golomb code, `se(v)`: code `k` is `(-1)^(k + 1) * ceil(k / 2)`.
///
/// In integers throughout: every code [`read_ue`] admits (2^64 - 2 at most) maps into `i64`, where
/// `BsIoSliceReader::read_se`'s float division rounds codes past 2^53 and, for the largest,
/// negates `i64::MIN`.
pub(crate) fn read_se(reader: &mut BsIoSliceReader) -> Result<i64> {
    let code = read_ue(reader)?;
    let magnitude = code.div_ceil(2) as i64;

    Ok(if code % 2 == 1 { magnitude } else { -magnitude })
}

/// Writes a signed Exp-Golomb code, `se(v)`: `v` is code `2v - 1` when positive, `-2v` otherwise.
///
/// In `u64`: every value [`read_se`] reads (a magnitude of 2^63 - 1 at most) is written back,
/// where `BitstreamIoWriter::write_se` doubles `v` in `i64`, which overflows for a magnitude of
/// 2^62 or more (a panic in a build with overflow checks). `i64::MIN`, whose code is 2^64, past what
/// [`read_ue`] admits, is refused.
pub(crate) fn write_se(writer: &mut BitstreamIoWriter, v: i64) -> Result<()> {
    let code = v
        .unsigned_abs()
        .checked_mul(2)
        .context("se(v) of i64::MIN has a code past 64 bits")?
        - u64::from(v > 0);
    writer.write_ue(code)?;

    Ok(())
}

/// Escapes the vec to annexb to avoid emulating a start code by accident
pub fn add_start_code_emulation_prevention_3_byte(data: &mut Vec<u8>) {
    let mut count = data.len();
    let mut i = 0;

    while i < count {
        if i > 2 && data[i - 2] == 0 && data[i - 1] == 0 && data[i] <= 3 {
            data.insert(i, 3);
            count += 1;
        }

        i += 1;
    }
}

/// Serializing an optional bitvec as a vec of bits
#[cfg(feature = "serde")]
pub(crate) fn opt_bitvec_ser_bits<S: Serializer>(
    bitvec: &Option<BitVec<u8, Msb0>>,
    s: S,
) -> Result<S::Ok, S::Error> {
    let bits: Vec<u8> = if let Some(vec) = bitvec {
        vec.iter().map(|b| *b as u8).collect()
    } else {
        Vec::new()
    };
    bits.serialize(s)
}
