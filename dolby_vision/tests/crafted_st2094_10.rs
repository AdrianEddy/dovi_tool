//! Crafted ST 2094-10 ITU-T T.35 payloads the parse refuses instead of aborting or panicking.
//!
//! Each payload is written field by field ([`Bits`]) as `ST2094_10ItuT35::parse_itu_t35_dashif` reads it: the T.35
//! country and provider codes, `GA94`, `user_data_type_code` 0x08 (CM data), then the CM data's fields.

use dolby_vision::st2094_10::itu_t35::{ST2094_10ItuT35, UserDataTypeStruct};

/// A payload's bits, most significant first.
#[derive(Default)]
struct Bits {
    bits: Vec<bool>,
}

impl Bits {
    /// `n` bits of `value`.
    fn u(&mut self, n: u32, value: u64) -> &mut Self {
        for i in (0..n).rev() {
            self.bits.push((value >> i) & 1 == 1);
        }
        self
    }

    /// `ue(v)` of `value`.
    fn ue(&mut self, value: u64) -> &mut Self {
        let code = u128::from(value) + 1;
        let leading_zero_bits = 127 - code.leading_zeros();
        for _ in 0..leading_zero_bits {
            self.bits.push(false);
        }
        self.bits.push(true);
        for i in (0..leading_zero_bits).rev() {
            self.bits.push((code >> i) & 1 == 1);
        }
        self
    }

    /// The bits written, by the byte (the last one padded with zero bits).
    fn bytes(&self) -> Vec<u8> {
        self.bits
            .chunks(8)
            .map(|byte| {
                byte.iter().fold(0u8, |acc, &b| (acc << 1) | u8::from(b)) << (8 - byte.len())
            })
            .collect()
    }
}

/// A CM data payload: its start (`ccm_profile`, `ccm_level`, `coefficient_log2_denom` 23, the depths), each
/// component's `pieces` pieces (8-bit pivots), each piece a polynomial of `poly_order_minus1`, coefficients 0.
fn cm_data(depths_minus8: [u64; 3], pieces: u64, poly_order_minus1: u64) -> Vec<u8> {
    let mut bits = Bits::default();
    bits.u(8, 0xB5).u(16, 0x31).u(32, 0x4741_3934).u(8, 0x08);
    bits.u(4, 0)
        .u(4, 0)
        .ue(23)
        .ue(depths_minus8[0])
        .ue(depths_minus8[1])
        .ue(depths_minus8[2])
        .u(1, 1);
    for _ in 0..3 {
        bits.ue(pieces - 1);
        for _ in 0..pieces.min(9) + 1 {
            bits.u(8, 0);
        }
    }
    for _ in 0..3 {
        for _ in 0..pieces.min(9) {
            bits.ue(0).ue(poly_order_minus1);
            for _ in 0..poly_order_minus1.min(1) + 2 {
                bits.ue(0).u(23, 0);
            }
        }
    }
    // Room for every field a refusal stops before.
    bits.u(32, 0x8080_8080);
    bits.bytes()
}

fn refusal(data: &[u8]) -> String {
    match ST2094_10ItuT35::parse_itu_t35_dashif(data) {
        Ok(parsed) => panic!("refused, not parsed: {parsed:?}"),
        Err(e) => format!("{e:#}"),
    }
}

#[test]
fn a_crafted_cm_data_payload_parses_whole() {
    let parsed = ST2094_10ItuT35::parse_itu_t35_dashif(&cm_data([0, 0, 4], 1, 0)).unwrap();
    let UserDataTypeStruct::CMData(cm) = parsed.user_data_type_struct else {
        panic!("CM data");
    };
    assert_eq!(cm.num_pivots_minus2, [0, 0, 0]);
    assert_eq!(cm.hdr_bit_depth_minus8, 4);
}

/// `&data[..7]` panicked on less.
#[test]
fn data_shorter_than_its_start_bytes_is_refused() {
    for len in 0..=6 {
        let e = refusal(&[0xB5, 0x00, 0x31, 0x47, 0x41, 0x39][..len]);
        assert!(e.contains("shorter than its 7 start bytes"), "{e}");
    }
}

/// `num_pivots_minus2` sized the pivots' `Vec` unchecked: 2^40 asked terabytes and aborted.
#[test]
fn a_curve_past_eight_pieces_is_refused_before_its_pivots_are_allocated() {
    for pieces in [9, 1 << 40] {
        let e = refusal(&cm_data([0, 0, 4], pieces, 0));
        assert!(
            e.contains(&format!(
                "num_pivots_minus2 {} states more than 8 pieces",
                pieces - 1
            )),
            "{e}"
        );
    }
}

/// `poly_order_minus1` sized each piece's coefficients unchecked.
#[test]
fn a_polynomial_past_second_order_is_refused_before_its_coefficients_are_allocated() {
    for order in [2, 1 << 40] {
        let e = refusal(&cm_data([0, 0, 4], 1, order));
        assert!(
            e.contains(&format!("poly_order_minus1 {order} should be <= 1")),
            "{e}"
        );
    }
}

/// A depth past 16 bits sized a read (`el_bit_depth_minus8 as u32 + 8` overflowed on the largest).
#[test]
fn a_bit_depth_past_16_bits_is_refused() {
    let e = refusal(&cm_data([0, u64::from(u32::MAX), 4], 1, 0));
    assert!(
        e.contains(&format!(
            "el_bit_depth_minus8 {} states a depth past 16 bits",
            u32::MAX
        )),
        "{e}"
    );
}
