//! Pictures that travel next to their message instead of inside it.
//!
//! Packing a picture into a message copies it twice on each side. A message that holds a picture
//! is therefore sent as two frames: the raw pixels, then the message with an empty pixel buffer.

use crate::error::IpcError;
use crate::media_wire::MediaToHost;
use crate::messages::{
    HostToRenderer, RendererToHost, WireRealtimeEvent, WireRequest, WireResponse,
};

/// Pixel buffer of a message together with the picture size in pixels.
pub(crate) struct PixelSlot<'a> {
    width: u32,
    height: u32,
    pixels: &'a mut Vec<u8>,
}

/// Message that can hold one RGBA picture.
pub(crate) trait CarriesPixels: Sized {
    /// Copy the message without its pixels, and borrow the pixels.
    ///
    /// `None` when the message holds no picture, or one whose bytes do not fit its size. Such a
    /// message travels in one frame.
    fn split_pixels(&self) -> Option<(Self, &[u8])>;

    /// Return the pixel buffer of a message that can hold a picture.
    fn pixel_slot(&mut self) -> Option<PixelSlot<'_>>;
}

/// Put `pixels` from their own frame into the message that followed them.
pub(crate) fn attach_pixels<M: CarriesPixels>(
    mut message: M,
    pixels: Option<Vec<u8>>,
) -> Result<M, IpcError> {
    let Some(pixels) = pixels else {
        return Ok(message);
    };
    let Some(slot) = message.pixel_slot() else {
        return Err(IpcError::Codec(format!(
            "{} pixel bytes came before a message without a picture",
            pixels.len()
        )));
    };
    if !slot.pixels.is_empty() || !fits(slot.width, slot.height, &pixels) {
        return Err(IpcError::Codec(format!(
            "{} pixel bytes do not fit a picture of {}x{} pixels",
            pixels.len(),
            slot.width,
            slot.height
        )));
    }
    *slot.pixels = pixels;
    Ok(message)
}

fn fits(width: u32, height: u32, pixels: &[u8]) -> bool {
    let expected = (u64::from(width) * u64::from(height)).checked_mul(4);
    !pixels.is_empty() && expected == u64::try_from(pixels.len()).ok()
}

impl CarriesPixels for WireResponse {
    fn split_pixels(&self) -> Option<(Self, &[u8])> {
        let RendererToHost::CaptureFrame {
            width,
            height,
            rgba,
            sensitive_rects,
            oopif_rects,
        } = &self.reply
        else {
            return None;
        };
        let message = Self {
            request_id: self.request_id,
            reply: RendererToHost::CaptureFrame {
                width: *width,
                height: *height,
                rgba: Vec::new(),
                sensitive_rects: sensitive_rects.clone(),
                oopif_rects: oopif_rects.clone(),
            },
        };
        fits(*width, *height, rgba).then_some((message, rgba))
    }

    fn pixel_slot(&mut self) -> Option<PixelSlot<'_>> {
        let RendererToHost::CaptureFrame {
            width,
            height,
            rgba,
            ..
        } = &mut self.reply
        else {
            return None;
        };
        Some(PixelSlot {
            width: *width,
            height: *height,
            pixels: rgba,
        })
    }
}

impl CarriesPixels for WireRequest {
    fn split_pixels(&self) -> Option<(Self, &[u8])> {
        let HostToRenderer::RealtimeEvent {
            frame_id,
            event: WireRealtimeEvent::MediaPicture { player_id, picture },
        } = &self.command
        else {
            return None;
        };
        let (picture, pixels) = picture.split_pixels()?;
        let message = Self {
            request_id: self.request_id,
            command: HostToRenderer::RealtimeEvent {
                frame_id: *frame_id,
                event: WireRealtimeEvent::MediaPicture {
                    player_id: *player_id,
                    picture,
                },
            },
        };
        Some((message, pixels))
    }

    fn pixel_slot(&mut self) -> Option<PixelSlot<'_>> {
        let HostToRenderer::RealtimeEvent {
            event: WireRealtimeEvent::MediaPicture { picture, .. },
            ..
        } = &mut self.command
        else {
            return None;
        };
        picture.pixel_slot()
    }
}

impl CarriesPixels for MediaToHost {
    fn split_pixels(&self) -> Option<(Self, &[u8])> {
        let Self::Picture(picture) = self else {
            return None;
        };
        let (picture, pixels) = picture.split_pixels()?;
        Some((Self::Picture(picture), pixels))
    }

    fn pixel_slot(&mut self) -> Option<PixelSlot<'_>> {
        let Self::Picture(picture) = self else {
            return None;
        };
        picture.pixel_slot()
    }
}

impl CarriesPixels for crate::media_wire::WireMediaPicture {
    fn split_pixels(&self) -> Option<(Self, &[u8])> {
        let message = Self {
            start_us: self.start_us,
            next_us: self.next_us,
            natural_width: self.natural_width,
            natural_height: self.natural_height,
            width: self.width,
            height: self.height,
            rgba: Vec::new(),
        };
        fits(self.width, self.height, &self.rgba).then_some((message, &self.rgba))
    }

    fn pixel_slot(&mut self) -> Option<PixelSlot<'_>> {
        Some(PixelSlot {
            width: self.width,
            height: self.height,
            pixels: &mut self.rgba,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::MessageTag;
    use crate::limits::{MAX_FRAME_BYTES, MAX_PIXEL_FRAME_BYTES};
    use crate::media_wire::WireMediaPicture;
    use crate::transport::FramedTransport;

    fn capture(width: u32, height: u32, rgba: Vec<u8>) -> WireResponse {
        WireResponse {
            request_id: 7,
            reply: RendererToHost::CaptureFrame {
                width,
                height,
                rgba,
                sensitive_rects: Vec::new(),
                oopif_rects: Vec::new(),
            },
        }
    }

    fn picture() -> WireMediaPicture {
        WireMediaPicture {
            start_us: 1,
            next_us: Some(2),
            natural_width: 4,
            natural_height: 2,
            width: 2,
            height: 1,
            rgba: vec![1, 2, 3, 4, 5, 6, 7, 8],
        }
    }

    #[tokio::test]
    async fn a_picture_larger_than_a_message_arrives() {
        let (mut host, mut page) = FramedTransport::pair().expect("pair");
        let (width, height) = (3840_u32, 2160_u32);
        let mut rgba = vec![9; width as usize * height as usize * 4];
        assert!(rgba.len() > MAX_FRAME_BYTES);
        *rgba.last_mut().expect("pixel") = 77;
        let sent = capture(width, height, rgba);
        let (result, received) = tokio::join!(page.send_response(&sent), host.recv_response());
        result.expect("sent");
        assert!(received.expect("received") == sent);
    }

    #[tokio::test]
    async fn pictures_and_other_messages_keep_their_order() {
        let (mut host, mut page) = FramedTransport::pair().expect("pair");
        let ack = WireResponse {
            request_id: 8,
            reply: RendererToHost::ControlGenAck {
                control_generation: 3,
            },
        };
        let shown = capture(1, 2, vec![5; 8]);
        let odd = capture(10, 10, vec![5; 8]);
        for response in [&ack, &shown, &odd, &ack] {
            page.send_response(response).await.expect("sent");
        }
        for response in [&ack, &shown, &odd, &ack] {
            assert_eq!(&host.recv_response().await.expect("received"), response);
        }

        let event = WireRequest {
            request_id: 9,
            command: HostToRenderer::RealtimeEvent {
                frame_id: 4,
                event: WireRealtimeEvent::MediaPicture {
                    player_id: 5,
                    picture: picture(),
                },
            },
        };
        host.send_request(&event).await.expect("sent");
        assert_eq!(page.recv_request().await.expect("received"), event);

        let decoded = MediaToHost::Picture(picture());
        page.send_from_media(&decoded).await.expect("sent");
        assert_eq!(host.recv_from_media().await.expect("received"), decoded);
    }

    #[cfg(unix)]
    #[test]
    fn the_blocking_transport_moves_pictures_both_ways() {
        use crate::sync_transport::SyncFramedTransport;

        let (host, page) = std::os::unix::net::UnixStream::pair().expect("pair");
        let mut page = SyncFramedTransport::new(page);
        let mut host = SyncFramedTransport::new(host);
        let shown = capture(1, 2, vec![5; 8]);
        page.send_response(&shown).expect("sent");
        let (header, pixels) = host.recv_frame().expect("pixels");
        assert_eq!(header.tag, MessageTag::Pixels);
        assert_eq!(pixels, vec![5; 8]);
        let (header, payload) = host.recv_frame().expect("message");
        assert_eq!(header.tag, MessageTag::RendererReply);
        let message = WireResponse::decode_checked(&payload).expect("decoded");
        assert_eq!(attach_pixels(message, Some(pixels)), Ok(shown));

        let event = WireRequest {
            request_id: 9,
            command: HostToRenderer::RealtimeEvent {
                frame_id: 4,
                event: WireRealtimeEvent::MediaPicture {
                    player_id: 5,
                    picture: picture(),
                },
            },
        };
        let (message, pixels) = event.split_pixels().expect("picture");
        host.send_frame(MessageTag::Pixels, pixels).expect("sent");
        let payload = message.encode_checked().expect("encoded");
        host.send_frame(MessageTag::HostCommand, &payload)
            .expect("sent");
        assert_eq!(page.recv_request().expect("received"), event);
    }

    #[tokio::test]
    async fn pixels_that_fit_no_message_are_refused() {
        let ack = WireResponse {
            request_id: 8,
            reply: RendererToHost::ControlGenAck {
                control_generation: 3,
            },
        };
        for message in [ack, capture(2, 2, Vec::new()), capture(1, 1, vec![1; 4])] {
            let (mut host, mut page) = FramedTransport::pair().expect("pair");
            page.send_frame(MessageTag::Pixels, &[1; 4])
                .await
                .expect("sent");
            let payload = message.encode_checked().expect("encoded");
            page.send_frame(MessageTag::RendererReply, &payload)
                .await
                .expect("sent");
            assert!(matches!(
                host.recv_response().await,
                Err(IpcError::Codec(_))
            ));
        }

        let (mut host, mut page) = FramedTransport::pair().expect("pair");
        for _ in 0..2 {
            page.send_frame(MessageTag::Pixels, &[1; 4])
                .await
                .expect("sent");
        }
        assert!(matches!(
            host.recv_response().await,
            Err(IpcError::UnexpectedTag { .. })
        ));
        assert_eq!(
            MessageTag::Pixels.max_payload_bytes(),
            MAX_PIXEL_FRAME_BYTES
        );
    }
}
