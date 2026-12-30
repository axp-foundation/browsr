//! Headers of the pieces that MP4 and WebM streams consist of.

use crate::error::MediaError;

/// What a piece means for the stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PieceKind {
    /// Starts new track data.
    InitStart,
    /// MP4: the box with the tracks. It ends the track data.
    Movie,
    /// WebM: the element around all others.
    Segment,
    /// Start of media data. The track data is over before it.
    Media,
    Other,
}

/// Header of one piece.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Piece {
    pub(super) kind: PieceKind,
    pub(super) header_len: usize,
    /// Bytes to pass on before the next header. The parts of a WebM segment and of a cluster
    /// count as pieces of their own.
    pub(super) body_len: u64,
}

/// Read the MP4 box header at the start of `bytes`. `None` asks for more bytes.
pub(super) fn mp4_piece(bytes: &[u8]) -> Result<Option<Piece>, MediaError> {
    let (Some(size), Some(name)) = (be(bytes, 0, 4), bytes.get(4..8)) else {
        return Ok(None);
    };
    let (header_len, total) = match size {
        // The box goes to the end of the stream.
        0 => (8, u64::MAX),
        1 => match be(bytes, 8, 8) {
            Some(size) => (16, size),
            None => return Ok(None),
        },
        size => (8, size),
    };
    let known = name.iter().all(|byte| (0x20..0x7F).contains(byte));
    let body_len = total
        .checked_sub(header_len as u64)
        .filter(|_| known)
        .ok_or_else(|| MediaError::InvalidFormat("no MP4 box where one must start".to_owned()))?;
    let kind = match name {
        b"ftyp" => PieceKind::InitStart,
        b"moov" => PieceKind::Movie,
        b"moof" => PieceKind::Media,
        _ => PieceKind::Other,
    };
    Ok(Some(Piece {
        kind,
        header_len,
        body_len,
    }))
}

/// Read the WebM element header at the start of `bytes`. `None` asks for more bytes.
pub(super) fn webm_piece(bytes: &[u8]) -> Result<Option<Piece>, MediaError> {
    let Some(&first) = bytes.first() else {
        return Ok(None);
    };
    let id_len = first.leading_zeros() as usize + 1;
    if id_len > 4 {
        return Err(MediaError::InvalidFormat(
            "no WebM element where one must start".to_owned(),
        ));
    }
    let (Some(id), Some(&size_first)) = (be(bytes, 0, id_len), bytes.get(id_len)) else {
        return Ok(None);
    };
    let size_len = size_first.leading_zeros() as usize + 1;
    if size_len > 8 {
        return Err(MediaError::InvalidFormat(
            "a WebM element has no valid size".to_owned(),
        ));
    }
    let Some(size) = be(bytes, id_len, size_len) else {
        return Ok(None);
    };
    let bits = 7 * size_len as u32;
    let size = size & ((1 << bits) - 1);
    let unknown = size == (1 << bits) - 1;
    let kind = match id {
        0x1A45_DFA3 => PieceKind::InitStart,
        0x1853_8067 => PieceKind::Segment,
        0x1F43_B675 => PieceKind::Media,
        _ => PieceKind::Other,
    };
    let opens = matches!(kind, PieceKind::Segment | PieceKind::Media);
    if unknown && !opens {
        return Err(MediaError::InvalidFormat(format!(
            "WebM element {id:#X} without a size"
        )));
    }
    Ok(Some(Piece {
        kind,
        header_len: id_len + size_len,
        body_len: if opens { 0 } else { size },
    }))
}

fn be(bytes: &[u8], at: usize, len: usize) -> Option<u64> {
    let bytes = bytes.get(at..at + len)?;
    Some(
        bytes
            .iter()
            .fold(0, |value, byte| value << 8 | u64::from(*byte)),
    )
}

/// Length in microseconds that the `mehd` box of an MP4 init segment names.
pub(super) fn fragmented_duration_us(init: &[u8]) -> Option<u64> {
    let field = |name: &[u8; 4], short: usize, long: usize| {
        let body = init.windows(4).position(|window| window == name)? + 4;
        let wide = *init.get(body)? == 1;
        Some((body, wide, if wide { long } else { short }))
    };
    let (movie, _, scale_at) = field(b"mvhd", 12, 20)?;
    let scale = be(init, movie + scale_at, 4)?;
    let (extends, wide, _) = field(b"mehd", 0, 0)?;
    let ticks = be(init, extends + 4, if wide { 8 } else { 4 })?;
    let us = u128::from(ticks) * 1_000_000 / u128::from(scale.max(1));
    u64::try_from(us).ok().filter(|us| *us > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headers_ask_for_more_bytes_and_refuse_noise() {
        let boxed = [0, 0, 0, 20, b'm', b'o', b'o', b'v'];
        for cut in 0..8 {
            assert_eq!(mp4_piece(&boxed[..cut]).expect("short"), None);
        }
        let piece = mp4_piece(&boxed).expect("box").expect("whole");
        assert_eq!((piece.kind, piece.body_len), (PieceKind::Movie, 12));
        assert!(mp4_piece(&[0, 0, 0, 4, b'm', b'o', b'o', b'v']).is_err());
        assert!(mp4_piece(&[9; 8]).is_err());

        let cluster = [
            0x1F, 0x43, 0xB6, 0x75, 0x01, 255, 255, 255, 255, 255, 255, 255,
        ];
        for cut in 0..12 {
            assert_eq!(webm_piece(&cluster[..cut]).expect("short"), None);
        }
        let piece = webm_piece(&cluster).expect("element").expect("whole");
        assert_eq!((piece.kind, piece.body_len), (PieceKind::Media, 0));
        let block = webm_piece(&[0xA3, 0x84, 1])
            .expect("element")
            .expect("whole");
        assert_eq!((block.kind, block.body_len), (PieceKind::Other, 4));
        assert!(webm_piece(&[0xA3, 0xFF]).is_err());
        assert!(webm_piece(&[0, 1]).is_err());
    }
}
