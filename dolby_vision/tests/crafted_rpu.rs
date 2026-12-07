//! Crafted RPUs the parse refuses instead of aborting or panicking.
//!
//! Each RPU is written field by field ([`Rpu`]) as `DoviRpu::parse_unspec62_nalu` reads it: the
//! `rpu_nal_prefix`, a header, then whichever of the mapping and the DM metadata the case reaches,
//! the alignment, a correct CRC32 and the final 0x80, with emulation prevention. The CRC is right
//! so that each refusal is the field's, whichever order the parse checks them in.

use crc::{CRC_32_MPEG_2, Crc};
use dolby_vision::rpu::dovi_rpu::DoviRpu;
use dolby_vision::rpu::extension_metadata::blocks::ExtMetadataBlock;
use dolby_vision::utils::add_start_code_emulation_prevention_3_byte;

/// An RPU's bits, most significant first.
#[derive(Default)]
struct Rpu {
    bits: Vec<bool>,
}

impl Rpu {
    /// `n` bits of `value`.
    fn u(&mut self, n: u32, value: u64) -> &mut Self {
        for i in (0..n).rev() {
            self.bits.push((value >> i) & 1 == 1);
        }
        self
    }

    /// `ue(v)` of `value` (2^64 - 2 at most).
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

    /// `se(v)` of `value`.
    fn se(&mut self, value: i64) -> &mut Self {
        let code = if value > 0 {
            2 * value.unsigned_abs() - 1
        } else {
            2 * value.unsigned_abs()
        };
        self.ue(code)
    }

    /// The header of a profile 8 RPU (a 10-bit base layer, 12-bit VDR, no residual), up to and
    /// including `use_prev_vdr_rpu_flag`: `compressed` states compressed DM metadata.
    fn header(&mut self, dm_present: bool, compressed: bool, use_prev_vdr_rpu: bool) -> &mut Self {
        self.u(6, 2) // rpu_type
            .u(11, 18) // rpu_format
            .u(4, 1) // vdr_rpu_profile
            .u(4, 0) // vdr_rpu_level
            .u(1, 1) // vdr_seq_info_present_flag
            .u(1, 0) // chroma_resampling_explicit_filter_flag
            .u(2, 0) // coefficient_data_type
            .ue(23) // coefficient_log2_denom
            .u(2, 1) // vdr_rpu_normalized_idc
            .u(1, 0) // bl_video_full_range_flag
            .ue(2) // bl_bit_depth_minus8
            .ue(2) // el_bit_depth_minus8
            .ue(4) // vdr_bit_depth_minus8
            .u(1, 0) // spatial_resampling_filter_flag
            .u(3, u64::from(compressed)) // reserved_zero_3bits
            .u(1, 0) // el_spatial_resampling_filter_flag
            .u(1, 1) // disable_residual_flag
            .u(1, u64::from(dm_present)) // vdr_dm_metadata_present_flag
            .u(1, u64::from(use_prev_vdr_rpu)); // use_prev_vdr_rpu_flag
        if use_prev_vdr_rpu {
            self.ue(0); // prev_vdr_rpu_id
        }
        self
    }

    /// A mapping's start: its ids, then each component's curve of `pieces[c]` pieces (pivots from
    /// 0 to 1023), then one partition each way.
    fn mapping_curves(&mut self, pieces: [u64; 3]) -> &mut Self {
        self.ue(0).ue(0).ue(0); // vdr_rpu_id, mapping_color_space, mapping_chroma_format_idc
        for n in pieces {
            self.ue(n - 1); // num_pivots_minus2
            for i in 0..=n {
                self.u(10, i * 1023 / n);
            }
        }
        self.ue(0).ue(0) // num_x_partitions_minus1, num_y_partitions_minus1
    }

    /// A first-order polynomial piece: `poly_coef_int` `int0` and `int1`, zero fractions.
    fn linear_piece(&mut self, int0: i64, int1: i64) -> &mut Self {
        self.ue(0) // mapping_idc: polynomial
            .ue(0) // poly_order_minus1
            .u(1, 0) // linear_interp_flag
            .se(int0)
            .u(23, 0)
            .se(int1)
            .u(23, 0)
    }

    /// A first-order MMR piece: a zero constant and zero coefficients.
    fn mmr_piece(&mut self) -> &mut Self {
        self.ue(1) // mapping_idc: MMR
            .u(2, 0) // mmr_order_minus1
            .se(0) // mmr_constant_int
            .u(23, 0); // mmr_constant
        for _ in 0..7 {
            self.se(0).u(23, 0); // mmr_coef_int, mmr_coef
        }
        self
    }

    /// Compressed DM metadata's three ids and CM v2.9's `num_ext_blocks`, aligned.
    fn compressed_dm(&mut self, cmv29_blocks: u64) -> &mut Self {
        self.ue(0).ue(0).ue(0).ue(cmv29_blocks).align()
    }

    /// The bits written, by the byte (the last one padded with zero bits).
    fn bytes(&self) -> impl Iterator<Item = u8> + '_ {
        self.bits.chunks(8).map(|byte| {
            byte.iter().fold(0u8, |acc, &b| (acc << 1) | u8::from(b)) << (8 - byte.len())
        })
    }

    fn align(&mut self) -> &mut Self {
        while !self.bits.len().is_multiple_of(8) {
            self.bits.push(false);
        }
        self
    }

    /// The UNSPEC-62 payload: these fields after `rpu_nal_prefix`, aligned, the CRC32 of all but
    /// the prefix, 0x80, zero bytes up to the 25 the parse wants at least, emulation prevention.
    fn nalu(&mut self) -> Vec<u8> {
        self.align();
        let mut bytes = vec![0x19];
        bytes.extend(self.bytes());
        let crc = Crc::<u32>::new(&CRC_32_MPEG_2).checksum(&bytes[1..]);
        bytes.extend_from_slice(&crc.to_be_bytes());
        bytes.push(0x80);
        if bytes.len() < 25 {
            bytes.resize(25, 0);
        }
        add_start_code_emulation_prevention_3_byte(&mut bytes);
        bytes
    }
}

/// The refusal `nalu` parses to, as text.
fn refusal(nalu: &[u8]) -> String {
    match DoviRpu::parse_unspec62_nalu(nalu) {
        Ok(_) => panic!("the crafted RPU parsed"),
        Err(e) => format!("{e:#}"),
    }
}

/// A profile 8 RPU of three single-piece curves and no DM metadata, the first piece's
/// coefficients `int0` and `int1`.
fn minimal(pieces: [u64; 3], int0: i64, int1: i64) -> Vec<u8> {
    let mut rpu = Rpu::default();
    rpu.header(false, false, false).mapping_curves(pieces);
    let mut first = true;
    for n in pieces {
        for _ in 0..n {
            if std::mem::take(&mut first) {
                rpu.linear_piece(int0, int1);
            } else {
                rpu.linear_piece(0, 1);
            }
        }
    }
    rpu.nalu()
}

#[test]
fn a_crafted_rpu_s_parts_parse_whole() {
    // The builder's own check: the shape every case below departs from parses.
    let rpu =
        DoviRpu::parse_unspec62_nalu(&minimal([1, 1, 1], 0, 1)).expect("a minimal profile 8 RPU");
    assert_eq!(rpu.dovi_profile, 8);
}

/// verify-E6.md (a): `num_pivots_minus2` sized `vec![0; num_pivots]` from the stream; near 2^50 the
/// allocation failed and aborted the process.
#[test]
fn a_reshaping_curve_past_eight_pieces_is_refused_before_its_pivots_are_allocated() {
    for num_pivots_minus2 in [1 << 50, 8, u64::MAX - 2] {
        let mut rpu = Rpu::default();
        rpu.header(false, false, false)
            .ue(0)
            .ue(0)
            .ue(0)
            .ue(num_pivots_minus2);
        let e = refusal(&rpu.nalu());
        assert!(
            e.contains(&format!("num_pivots_minus2 {num_pivots_minus2}")),
            "{num_pivots_minus2}: {e}"
        );
    }
    // Eight pieces, the most, parse.
    let rpu = DoviRpu::parse_unspec62_nalu(&minimal([8, 1, 1], 0, 1)).expect("eight pieces");
    assert_eq!(
        rpu.rpu_data_mapping.expect("a mapping").curves[0].num_pivots_minus2,
        7
    );
}

/// verify-E6.md (b): `num_ext_blocks` sized `Vec::with_capacity` from the stream, reached in about
/// 30 bytes with `use_prev_vdr_rpu_flag` and compressed DM metadata: an abort.
#[test]
fn an_extension_block_count_past_the_cm_version_s_most_is_refused_before_it_is_allocated() {
    for num_ext_blocks in [1 << 50, 14] {
        let mut rpu = Rpu::default();
        rpu.header(true, true, true).compressed_dm(num_ext_blocks);
        let e = refusal(&rpu.nalu());
        assert!(
            e.contains(&format!(
                "num_ext_blocks {num_ext_blocks} is more than the 13 blocks CM v2.9"
            )),
            "{e}"
        );
    }
    // CM v4.0's, after an empty CM v2.9.
    let mut rpu = Rpu::default();
    rpu.header(true, true, true)
        .compressed_dm(0)
        .ue(1 << 50)
        .align();
    let e = refusal(&rpu.nalu());
    assert!(
        e.contains(&format!(
            "num_ext_blocks {} is more than the 13 blocks CM v4.0",
            1u64 << 50
        )),
        "{e}"
    );
}

/// verify-E6.md (c): a first-order polynomial piece with `linear_interp_flag` hit `unimplemented!`.
#[test]
fn a_linearly_interpolated_polynomial_piece_is_refused() {
    let mut rpu = Rpu::default();
    rpu.header(false, false, false).mapping_curves([1, 1, 1]);
    rpu.ue(0).ue(0).u(1, 1); // mapping_idc: polynomial, poly_order_minus1 0, linear_interp_flag
    let e = refusal(&rpu.nalu());
    assert!(e.contains("parse: Polynomial interpolation"), "{e}");
}

/// verify-E6.md (d): a level 8, 9 or 10 block of a length outside its set parsed, then
/// `required_bits` reached `unreachable!` (and a length past 2^61 overflowed its bit count first).
#[test]
fn a_cm_v4_block_of_a_length_outside_its_set_is_refused() {
    for (level, length, words) in [
        (8u64, 11u64, "none of 10, 12, 13, 19 and 25"),
        (8, 1 << 61, "none of 10, 12, 13, 19 and 25"),
        (9, 2, "neither 1 nor 17"),
        (10, 6, "neither 5 nor 21"),
    ] {
        let mut rpu = Rpu::default();
        rpu.header(true, true, true).compressed_dm(0);
        // CM v4.0: one block of `length` bytes (zeros as far as 32 of them).
        rpu.ue(1).align().ue(length).u(8, level);
        for _ in 0..length.min(32) {
            rpu.u(8, 0);
        }
        let e = refusal(&rpu.nalu());
        assert!(
            e.contains(&format!("level {level} block length {length} is {words}")),
            "{level}, {length}: {e}"
        );
    }
}

/// A `ue(v)` of 64 leading zero bits overflowed `1 << 64` in bitvec_helpers' reader (a panic with
/// overflow checks); its value is past 64 bits, so it is refused.
#[test]
fn an_exp_golomb_code_past_64_bits_is_refused() {
    let mut rpu = Rpu::default();
    rpu.u(6, 2)
        .u(11, 18)
        .u(4, 1)
        .u(4, 0)
        .u(1, 1)
        .u(1, 0)
        .u(2, 0);
    // coefficient_log2_denom: 64 zero bits, the 1, a 64-bit suffix.
    rpu.u(32, 0).u(32, 0).u(1, 1).u(32, 0).u(32, 5);
    let e = refusal(&rpu.nalu());
    assert!(e.contains("64 or more leading zero bits"), "{e}");
}

/// The largest `se(v)` codes read exactly and are written back: bitvec_helpers' float division read
/// `2^64 - 2` by negating `i64::MIN` (a panic with overflow checks) and `2^64 - 3` as `i64::MIN`,
/// and its `write_se` doubles in `i64`, which overflowed for a magnitude of 2^62 or more.
#[test]
fn the_largest_signed_exp_golomb_codes_read_exactly() {
    for value in [
        -i64::MAX,
        i64::MAX,
        -(1 << 62),
        1 << 62,
        -(1 << 53) - 1,
        (1 << 53) + 1,
    ] {
        let nalu = minimal([1, 1, 1], value, 1);
        let rpu = DoviRpu::parse_unspec62_nalu(&nalu).expect("parses");
        // The NAL unit's header, then the bytes the RPU was read from.
        let written = rpu.write_hevc_unspec62_nalu().expect("writes");
        assert_eq!(written[2..], nalu[..], "{value}: written back");
        let mapping = rpu.rpu_data_mapping.expect("a mapping");
        let poly = mapping.curves[0]
            .polynomial
            .as_ref()
            .expect("a polynomial curve");
        assert_eq!(poly.poly_coef_int[0][0], value);
    }
}

/// The syntax states each piece's mapping method; a curve holds one for all its pieces. A component
/// whose pieces changed method parsed into two half-filled curves, which the writer indexed past (a
/// panic in every build, reached by any rewrite of such an RPU): it is refused, in either order.
/// Pieces of one method parse and are written back.
#[test]
fn a_curve_whose_pieces_mix_mapping_methods_is_refused() {
    for polynomial_first in [true, false] {
        let mut rpu = Rpu::default();
        rpu.header(false, false, false).mapping_curves([2, 1, 1]);
        if polynomial_first {
            rpu.linear_piece(0, 1).mmr_piece();
        } else {
            rpu.mmr_piece().linear_piece(0, 1);
        }
        rpu.linear_piece(0, 1).linear_piece(0, 1);
        let e = refusal(&rpu.nalu());
        assert!(
            e.contains("component 0: its pieces mix mapping methods"),
            "{polynomial_first}: {e}"
        );
    }

    let nalu = minimal([2, 1, 1], 0, 1);
    let rpu = DoviRpu::parse_unspec62_nalu(&nalu).expect("two polynomial pieces");
    let written = rpu.write_hevc_unspec62_nalu().expect("writes");
    assert_eq!(written[2..], nalu[..], "written back");
}

/// The parse keeps the data between the payload's `rpu_alignment_zero_bit`s and the CRC32
/// (`remaining`); the writer wrote it straight after the payload, ahead of those bits. For a
/// payload that ends off the byte grid (a CM v4.0 block list's does unless its last block lands
/// on it), an unmodified RPU then failed its own CRC32 check, and a rewritten one (a level 5 block
/// set, as a scaled or padded picture's RPU is) went out with the data shifted into the alignment
/// bits: it no longer parsed (`rpu_alignment_zero_bit != 0`). oxivideo's fuzz target found it: a
/// profile 7 RPU (`assets/tests/data_before_crc32.bin`) with zero bytes inserted ahead of its
/// 0x80, so that its CRC32 field reads 0, the CRC32 of the bytes before it, its own CRC32 among
/// them. Here a profile 8 RPU of compressed DM metadata, an empty CM v2.9 block list and CM v4.0's
/// level 254 block, then three bytes ahead of its CRC32: written back to the bytes it was read
/// from, and rewritten with a level 5 block to an RPU that parses to the same data and that block.
#[test]
fn the_data_ahead_of_the_crc32_is_written_after_the_payload_s_alignment() {
    let extra = [0xC0u8, 0xFF, 0xEE];
    let mut rpu = Rpu::default();
    rpu.header(true, true, false).mapping_curves([1, 1, 1]);
    for _ in 0..3 {
        rpu.linear_piece(0, 1);
    }
    // CM v4.0: one level 254 block (`dm_mode` 0, `dm_version_index` 2), whose 27 bits end the
    // payload 3 bits past a byte.
    rpu.compressed_dm(0)
        .ue(1)
        .align()
        .ue(2)
        .u(8, 254)
        .u(8, 0)
        .u(8, 2);
    assert_eq!(rpu.bits.len() % 8, 3, "the payload ends off the byte grid");
    rpu.align();
    for byte in extra {
        rpu.u(8, u64::from(byte));
    }
    let nalu = rpu.nalu();

    let remaining = |rpu: &DoviRpu| -> Vec<u8> {
        let bits = rpu.remaining.as_ref().expect("data ahead of the CRC32");
        assert_eq!(bits.len() % 8, 0, "whole bytes");
        bits.as_raw_slice().to_vec()
    };
    let parsed = DoviRpu::parse_unspec62_nalu(&nalu).expect("parses");
    assert_eq!(remaining(&parsed), extra);
    let written = parsed
        .write_hevc_unspec62_nalu()
        .expect("writes unmodified");
    assert_eq!(written[2..], nalu[..], "written back");

    let mut placed = parsed;
    placed
        .set_active_area_offsets(0, 0, 180, 180)
        .expect("a level 5 block");
    let written = placed.write_hevc_unspec62_nalu().expect("writes modified");
    let again = DoviRpu::parse_unspec62_nalu(&written[2..]).expect("the rewritten RPU parses");
    assert_eq!(remaining(&again), extra, "its data kept ahead of the CRC32");
    let dm = again.vdr_dm_data.as_ref().expect("DM metadata");
    match dm.get_block(5) {
        Some(ExtMetadataBlock::Level5(l5)) => assert_eq!(l5.get_offsets(), (0, 0, 180, 180)),
        other => panic!("no level 5 block: {other:?}"),
    }
    assert!(
        matches!(dm.get_block(254), Some(ExtMetadataBlock::Level254(_))),
        "its CM v4.0 block kept"
    );
}

/// An AV1 T.35 payload whose EMDF container states a payload past the bytes left sized
/// `vec![0; size + 1]` from the stream (up to 4 GiB), and a size past 32 bits overflowed.
#[test]
fn an_av1_emdf_payload_past_the_data_left_is_refused_before_it_is_allocated() {
    // Provider code and oriented code, then the EMDF container's fixed header (27 bits).
    let mut obu = Rpu::default();
    obu.u(16, 0x3B).u(32, 0x800).u(27, 0x01BE_6841);
    // emdf_payload_size: 0xFF with read_more set twice, then 0x7F: 16842879 bytes.
    obu.u(8, 0xFF).u(1, 1).u(8, 0xFF).u(1, 1).u(8, 0x7F).u(1, 0);
    obu.align();
    let mut bytes = vec![0xB5];
    bytes.extend(obu.bytes());
    bytes.resize(40, 0);
    let e = format!(
        "{:#}",
        DoviRpu::parse_itu_t35_dovi_metadata_obu(&bytes).expect_err("refused")
    );
    assert!(
        e.contains("emdf_payload_size 16842879 is past the data left"),
        "{e}"
    );

    // A size whose groups shift past 32 bits, and one whose shift fits but whose `1 << 8` added
    // after it does not (0xFFFFFF shifts to 0xFFFFFF00).
    for groups in [&[0xFF; 5][..], &[0xFE, 0xFE, 0xFF]] {
        let mut obu = Rpu::default();
        obu.u(16, 0x3B).u(32, 0x800).u(27, 0x01BE_6841);
        for &group in groups {
            obu.u(8, group).u(1, 1);
        }
        obu.u(8, 0).u(1, 0).align();
        let mut bytes = vec![0xB5];
        bytes.extend(obu.bytes());
        bytes.resize(40, 0);
        let e = format!(
            "{:#}",
            DoviRpu::parse_itu_t35_dovi_metadata_obu(&bytes).expect_err("refused")
        );
        assert!(e.contains("variable_bits past 32 bits"), "{groups:x?}: {e}");
    }
}
