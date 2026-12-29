//! Received bytes at the alignment that archived messages need.

use std::ops::Deref;

use rkyv::util::AlignedVec;

use crate::error::IpcError;
use crate::limits::MAX_FRAME_BYTES;

/// Alignment of every archived message.
const MESSAGE_ALIGNMENT: usize = 16;

/// One received message. Copied only when the bytes start at an address with the wrong alignment.
pub(crate) enum AlignedBytes<'a> {
    /// The received bytes, already aligned.
    Borrowed(&'a [u8]),
    /// An aligned copy.
    Copied(AlignedVec<MESSAGE_ALIGNMENT>),
}

impl<'a> AlignedBytes<'a> {
    /// Check the size of `bytes` and align them.
    pub(crate) fn new(bytes: &'a [u8]) -> Result<Self, IpcError> {
        if bytes.len() > MAX_FRAME_BYTES {
            return Err(IpcError::FrameTooLarge {
                limit: MAX_FRAME_BYTES,
                actual: bytes.len(),
            });
        }
        if bytes.as_ptr().addr().is_multiple_of(MESSAGE_ALIGNMENT) {
            return Ok(Self::Borrowed(bytes));
        }
        let mut copy = AlignedVec::with_capacity(bytes.len());
        copy.extend_from_slice(bytes);
        Ok(Self::Copied(copy))
    }
}

impl Deref for AlignedBytes<'_> {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        match self {
            Self::Borrowed(bytes) => bytes,
            Self::Copied(copy) => copy,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_misaligned_bytes_are_copied() {
        let mut store = AlignedVec::<MESSAGE_ALIGNMENT>::new();
        store.extend_from_slice(&[1, 2, 3, 4, 5]);

        let aligned = AlignedBytes::new(&store).expect("aligned");
        assert!(matches!(aligned, AlignedBytes::Borrowed(_)));
        assert_eq!(&*aligned, &[1, 2, 3, 4, 5]);

        let shifted = AlignedBytes::new(&store[1..]).expect("shifted");
        assert!(matches!(shifted, AlignedBytes::Copied(_)));
        assert_eq!(&*shifted, &[2, 3, 4, 5]);
        assert!(shifted.as_ptr().addr().is_multiple_of(MESSAGE_ALIGNMENT));
    }
}
