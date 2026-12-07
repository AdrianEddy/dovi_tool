use bitvec_helpers::bitstream_io_reader::BsIoSliceReader;

use super::ReservedExtMetadataBlock;
use crate::rpu::extension_metadata::blocks::ExtMetadataBlock;

/// The bound on a reserved block's length, defensive: the RPU parse does not reach it while it
/// refuses an unknown level before it (`parse_block`'s FIXME). A length past the bytes left is
/// refused before the block's data is allocated; one within them is read.
#[test]
fn a_reserved_block_longer_than_the_data_left_is_refused_before_it_is_allocated() {
    let data = [1, 2, 3];
    for length in [4, u64::MAX] {
        let mut reader = BsIoSliceReader::from_slice(&data);
        let e = ReservedExtMetadataBlock::parse(length, 16, &mut reader).expect_err("refused");
        assert!(
            e.to_string().contains(&format!(
                "reserved block length {length} is past the data left"
            )),
            "{length}: {e}"
        );
    }

    let mut reader = BsIoSliceReader::from_slice(&data);
    match ReservedExtMetadataBlock::parse(3, 16, &mut reader).expect("three bytes left") {
        ExtMetadataBlock::Reserved(block) => assert_eq!(block.data, data),
        other => panic!("not a reserved block: {other:?}"),
    }
}
