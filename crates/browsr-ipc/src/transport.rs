//! Async length-capped framed IPC transport over cross-OS [`IpcStream`].

use std::io::ErrorKind;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::error::IpcError;
use crate::frame::{FrameHeader, Handshake, MessageTag, SandboxAttestation};
use crate::ipc_stream::{IpcReadHalf, IpcStream, IpcWriteHalf};
use crate::limits::FRAME_HEADER_BYTES;
use crate::messages::{WireRequest, WireResponse};
use crate::pixels::{CarriesPixels as _, attach_pixels};

/// Bidirectional framed IPC transport over a cross-OS [`IpcStream`].
pub struct FramedTransport {
    stream: IpcStream,
}

/// Read half of a split `FramedTransport`.
pub struct FramedReader {
    reader: IpcReadHalf,
}

/// Write half of a split `FramedTransport`.
pub struct FramedWriter {
    writer: IpcWriteHalf,
}

impl FramedTransport {
    /// Wrap an existing connected IPC stream (`IpcStream`, `UnixStream` on Unix).
    #[must_use]
    pub fn new(stream: impl Into<IpcStream>) -> Self {
        Self {
            stream: stream.into(),
        }
    }

    /// Create a connected `(host, renderer)` local [`IpcStream`] pair wrapped as transports.
    pub fn pair() -> Result<(Self, Self), IpcError> {
        let (a, b) = IpcStream::pair().map_err(map_io_error)?;
        Ok((Self::new(a), Self::new(b)))
    }

    /// Split into independent read and write halves for concurrent multiplexing.
    #[must_use]
    pub fn into_split(self) -> (FramedReader, FramedWriter) {
        let (reader, writer) = self.stream.into_split();
        (FramedReader { reader }, FramedWriter { writer })
    }

    /// Encode and send a length-capped frame with `tag` and `payload`.
    pub async fn send_frame(&mut self, tag: MessageTag, payload: &[u8]) -> Result<(), IpcError> {
        write_frame_to(&mut self.stream, tag, payload).await
    }

    /// Read a frame header, check limits before allocating, and read the payload.
    pub async fn recv_frame(&mut self) -> Result<(FrameHeader, Vec<u8>), IpcError> {
        read_frame_from(&mut self.stream).await
    }

    /// Read one message with `tag`, and the pixels that came before it.
    pub(crate) async fn recv_message(
        &mut self,
        tag: MessageTag,
    ) -> Result<(Vec<u8>, Option<Vec<u8>>), IpcError> {
        read_message_from(&mut self.stream, tag).await
    }

    /// Perform the host side of the bidirectional session handshake.
    pub async fn handshake_host(&mut self, build_id: &str) -> Result<(), IpcError> {
        let _ = self.handshake_host_attested(build_id).await?;
        Ok(())
    }

    /// Perform the host handshake and return any child-attested [`SandboxAttestation`].
    pub async fn handshake_host_attested(
        &mut self,
        build_id: &str,
    ) -> Result<Option<SandboxAttestation>, IpcError> {
        let hello = Handshake::new(build_id, "host");
        let payload = hello.encode()?;
        self.send_frame(MessageTag::Handshake, &payload).await?;
        let (header, reply_bytes) = self.recv_frame().await?;
        expect_tag(MessageTag::Handshake, header.tag)?;
        let reply = Handshake::decode_checked(&reply_bytes)?;
        reply.check_against(build_id, "renderer")?;
        Ok(reply.sandbox_attestation)
    }

    /// Perform the renderer side of the bidirectional session handshake.
    pub async fn handshake_renderer(&mut self, build_id: &str) -> Result<(), IpcError> {
        self.handshake_renderer_with_attestation(build_id, None)
            .await
    }

    /// Perform the renderer handshake and attach a post-apply [`SandboxAttestation`].
    pub async fn handshake_renderer_with_attestation(
        &mut self,
        build_id: &str,
        attestation: Option<SandboxAttestation>,
    ) -> Result<(), IpcError> {
        let (header, incoming_bytes) = self.recv_frame().await?;
        expect_tag(MessageTag::Handshake, header.tag)?;
        let incoming = Handshake::decode_checked(&incoming_bytes)?;
        incoming.check_against(build_id, "host")?;
        let reply = Handshake::new(build_id, "renderer").with_sandbox_attestation(attestation);
        let payload = reply.encode()?;
        self.send_frame(MessageTag::Handshake, &payload).await
    }

    /// Serialize and send a checked `WireRequest`.
    pub async fn send_request(&mut self, request: &WireRequest) -> Result<(), IpcError> {
        write_request_to(&mut self.stream, request).await
    }

    /// Receive, `bytecheck`-verify, and decode a `WireRequest`.
    pub async fn recv_request(&mut self) -> Result<WireRequest, IpcError> {
        let (payload, pixels) =
            read_message_from(&mut self.stream, MessageTag::HostCommand).await?;
        attach_pixels(WireRequest::decode_checked(&payload)?, pixels)
    }

    /// Serialize and send a checked `WireResponse`.
    pub async fn send_response(&mut self, response: &WireResponse) -> Result<(), IpcError> {
        write_response_to(&mut self.stream, response).await
    }

    /// Receive, `bytecheck`-verify, and decode a `WireResponse`.
    pub async fn recv_response(&mut self) -> Result<WireResponse, IpcError> {
        let (payload, pixels) =
            read_message_from(&mut self.stream, MessageTag::RendererReply).await?;
        attach_pixels(WireResponse::decode_checked(&payload)?, pixels)
    }
}

impl FramedReader {
    /// Read a frame header, check limits before allocating, and read the payload.
    pub async fn recv_frame(&mut self) -> Result<(FrameHeader, Vec<u8>), IpcError> {
        read_frame_from(&mut self.reader).await
    }

    /// Receive, `bytecheck`-verify, and decode a `WireRequest`.
    pub async fn recv_request(&mut self) -> Result<WireRequest, IpcError> {
        let (payload, pixels) =
            read_message_from(&mut self.reader, MessageTag::HostCommand).await?;
        attach_pixels(WireRequest::decode_checked(&payload)?, pixels)
    }

    /// Receive, `bytecheck`-verify, and decode a `WireResponse`.
    pub async fn recv_response(&mut self) -> Result<WireResponse, IpcError> {
        let (payload, pixels) =
            read_message_from(&mut self.reader, MessageTag::RendererReply).await?;
        attach_pixels(WireResponse::decode_checked(&payload)?, pixels)
    }
}

impl FramedWriter {
    /// Encode and send a length-capped frame with `tag` and `payload`.
    pub async fn send_frame(&mut self, tag: MessageTag, payload: &[u8]) -> Result<(), IpcError> {
        write_frame_to(&mut self.writer, tag, payload).await
    }

    /// Serialize and send a checked `WireRequest`.
    pub async fn send_request(&mut self, request: &WireRequest) -> Result<(), IpcError> {
        write_request_to(&mut self.writer, request).await
    }

    /// Serialize and send a checked `WireResponse`.
    pub async fn send_response(&mut self, response: &WireResponse) -> Result<(), IpcError> {
        write_response_to(&mut self.writer, response).await
    }
}

async fn write_frame_to<W: AsyncWrite + Unpin>(
    writer: &mut W,
    tag: MessageTag,
    payload: &[u8],
) -> Result<(), IpcError> {
    let header = FrameHeader::new(payload.len(), tag, 0)?;
    writer
        .write_all(&header.encode())
        .await
        .map_err(map_io_error)?;
    if !payload.is_empty() {
        writer.write_all(payload).await.map_err(map_io_error)?;
    }
    writer.flush().await.map_err(map_io_error)
}

async fn write_request_to<W: AsyncWrite + Unpin>(
    writer: &mut W,
    request: &WireRequest,
) -> Result<(), IpcError> {
    let tag = MessageTag::HostCommand;
    if let Some((request, pixels)) = request.split_pixels() {
        write_frame_to(writer, MessageTag::Pixels, pixels).await?;
        return write_frame_to(writer, tag, &request.encode_checked()?).await;
    }
    write_frame_to(writer, tag, &request.encode_checked()?).await
}

async fn write_response_to<W: AsyncWrite + Unpin>(
    writer: &mut W,
    response: &WireResponse,
) -> Result<(), IpcError> {
    let tag = MessageTag::RendererReply;
    if let Some((response, pixels)) = response.split_pixels() {
        write_frame_to(writer, MessageTag::Pixels, pixels).await?;
        return write_frame_to(writer, tag, &response.encode_checked()?).await;
    }
    write_frame_to(writer, tag, &response.encode_checked()?).await
}

/// Read one message with `tag`, and the pixels that came before it.
async fn read_message_from<R: AsyncRead + Unpin>(
    reader: &mut R,
    tag: MessageTag,
) -> Result<(Vec<u8>, Option<Vec<u8>>), IpcError> {
    let (header, payload) = read_frame_from(reader).await?;
    if header.tag != MessageTag::Pixels {
        expect_tag(tag, header.tag)?;
        return Ok((payload, None));
    }
    let (header, message) = read_frame_from(reader).await?;
    expect_tag(tag, header.tag)?;
    Ok((message, Some(payload)))
}

async fn read_frame_from<R: AsyncRead + Unpin>(
    reader: &mut R,
) -> Result<(FrameHeader, Vec<u8>), IpcError> {
    let mut raw_header = [0u8; FRAME_HEADER_BYTES];
    reader
        .read_exact(&mut raw_header)
        .await
        .map_err(map_io_error)?;
    // Check header bounds before allocating payload storage.
    let header = FrameHeader::decode(raw_header, 0)?;
    let payload_len = header.payload_len as usize;
    let mut payload = Vec::with_capacity(payload_len);
    reader
        .take(u64::from(header.payload_len))
        .read_to_end(&mut payload)
        .await
        .map_err(map_io_error)?;
    if payload.len() != payload_len {
        return Err(IpcError::TransportClosed);
    }
    Ok((header, payload))
}

fn expect_tag(expected: MessageTag, actual: MessageTag) -> Result<(), IpcError> {
    if expected != actual {
        return Err(IpcError::UnexpectedTag {
            expected: expected as u32,
            actual: actual as u32,
        });
    }
    Ok(())
}

fn map_io_error(err: std::io::Error) -> IpcError {
    match err.kind() {
        ErrorKind::UnexpectedEof | ErrorKind::BrokenPipe | ErrorKind::ConnectionReset => {
            IpcError::TransportClosed
        }
        _ => IpcError::Io(err.to_string()),
    }
}
