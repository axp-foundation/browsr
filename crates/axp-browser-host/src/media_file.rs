//! Bytes of a media file that the host loads in ranges for a media process.
//!
//! The host moves the bytes and never reads their meaning.

use std::collections::VecDeque;
use std::sync::Arc;

use axp_browser_ipc::MAX_MEDIA_READ_BYTES;
use axp_browser_net::{NetworkClient, NetworkRequest, NetworkResponse};
use tokio::task::JoinSet;

const BLOCK_BYTES: u64 = MAX_MEDIA_READ_BYTES as u64;
/// Blocks kept for repeated reads: 16 MiB.
const MAX_KEPT_BLOCKS: usize = 32;
/// Largest file from a server that sends no ranges.
const MAX_WHOLE_FILE_BYTES: usize = 64 * 1024 * 1024;
/// Tries for one block before the player ends.
const MAX_BLOCK_TRIES: u32 = 3;

/// Network access of the page that owns a media player.
#[derive(Debug, Clone)]
pub struct MediaNetwork {
    /// Client with the address rules and cookies of the profile.
    pub client: NetworkClient,
    /// `(profile, page origin)` that selects the cookies.
    pub cookie_context: (String, String),
}

enum Source {
    Whole(Vec<u8>),
    Ranges(Arc<RangeSource>),
}

struct RangeSource {
    network: MediaNetwork,
    url: String,
}

/// A media file that answers reads at any offset.
pub(crate) struct MediaFile {
    source: Source,
    len: u64,
    /// Loaded blocks, the most recently used last.
    blocks: VecDeque<(u64, Vec<u8>)>,
    /// Load of the block after the last one read.
    ahead: JoinSet<(u64, Result<Vec<u8>, String>)>,
    ahead_index: Option<u64>,
}

impl MediaFile {
    pub(crate) fn from_bytes(bytes: Vec<u8>) -> Self {
        let len = bytes.len() as u64;
        Self::new(Source::Whole(bytes), len)
    }

    /// Load the start of the file at `url` and learn its length.
    pub(crate) async fn open(network: MediaNetwork, url: String) -> Result<Self, String> {
        let source = RangeSource { network, url };
        let response = source.request(0).await?;
        match response.status {
            206 => {
                let len = range_of(&response)
                    .filter(|(start, _)| *start == 0)
                    .map(|(_, len)| len)
                    .ok_or("the server sent a range without the file length")?;
                let first = block_of(response, 0, len)?;
                let mut file = Self::new(Source::Ranges(Arc::new(source)), len);
                file.keep(0, first);
                Ok(file)
            }
            200 => Ok(Self::from_bytes(response.body)),
            status => Err(format!("the server answered with status {status}")),
        }
    }

    fn new(source: Source, len: u64) -> Self {
        Self {
            source,
            len,
            blocks: VecDeque::new(),
            ahead: JoinSet::new(),
            ahead_index: None,
        }
    }

    pub(crate) fn len(&self) -> u64 {
        self.len
    }

    /// Return up to `len` bytes from `offset`. Empty past the end.
    pub(crate) async fn read(&mut self, offset: u64, len: u32) -> Result<Vec<u8>, String> {
        if offset >= self.len {
            return Ok(Vec::new());
        }
        let len = (len as usize).min(MAX_MEDIA_READ_BYTES);
        let source = match &self.source {
            Source::Whole(bytes) => return Ok(piece(bytes, offset, len)),
            Source::Ranges(source) => Arc::clone(source),
        };
        let index = offset / BLOCK_BYTES;
        if !self.touch(index) {
            let block = self.load(&source, index).await?;
            self.keep(index, block);
        }
        self.load_ahead(&source, index + 1);
        let block = self.blocks.back().map_or(&[][..], |(_, bytes)| bytes);
        Ok(piece(block, offset - index * BLOCK_BYTES, len))
    }

    async fn load(&mut self, source: &Arc<RangeSource>, index: u64) -> Result<Vec<u8>, String> {
        if self.ahead_index == Some(index) {
            self.ahead_index = None;
            if let Some(Ok((_, Ok(block)))) = self.ahead.join_next().await {
                return Ok(block);
            }
        }
        source.block(index, self.len).await
    }

    fn load_ahead(&mut self, source: &Arc<RangeSource>, index: u64) {
        let wanted = index * BLOCK_BYTES < self.len
            && self.ahead_index != Some(index)
            && !self.blocks.iter().any(|(kept, _)| *kept == index);
        if !wanted {
            return;
        }
        // A jump makes the running load useless.
        self.ahead = JoinSet::new();
        self.ahead_index = Some(index);
        let (source, len) = (Arc::clone(source), self.len);
        self.ahead
            .spawn(async move { (index, source.block(index, len).await) });
    }

    /// Move the block `index` to the back. Return `false` when it is not loaded.
    fn touch(&mut self, index: u64) -> bool {
        let Some(at) = self.blocks.iter().position(|(kept, _)| *kept == index) else {
            return false;
        };
        if let Some(block) = self.blocks.remove(at) {
            self.blocks.push_back(block);
        }
        true
    }

    fn keep(&mut self, index: u64, block: Vec<u8>) {
        while self.blocks.len() >= MAX_KEPT_BLOCKS {
            self.blocks.pop_front();
        }
        self.blocks.push_back((index, block));
    }
}

impl RangeSource {
    async fn request(&self, index: u64) -> Result<NetworkResponse, String> {
        let start = index * BLOCK_BYTES;
        let mut request = NetworkRequest::get(&self.url);
        request.headers = vec![
            (
                "range".to_owned(),
                format!("bytes={start}-{}", start + BLOCK_BYTES - 1),
            ),
            ("accept".to_owned(), "*/*".to_owned()),
            ("accept-encoding".to_owned(), "identity".to_owned()),
        ];
        // Only the first answer can be the whole file.
        request.max_body_bytes = Some(if index == 0 {
            MAX_WHOLE_FILE_BYTES
        } else {
            MAX_MEDIA_READ_BYTES
        });
        request.cookie_context = Some(self.network.cookie_context.clone());
        self.network
            .client
            .send(request)
            .await
            .map_err(|err| err.to_string())
    }

    async fn block(&self, index: u64, file_len: u64) -> Result<Vec<u8>, String> {
        let mut tries = 0;
        loop {
            tries += 1;
            let result = match self.request(index).await {
                Ok(response) => self.check_block(response, index, file_len),
                Err(err) => Err(err),
            };
            if result.is_ok() || tries >= MAX_BLOCK_TRIES {
                return result;
            }
            tokio::time::sleep(std::time::Duration::from_millis(250 * u64::from(tries))).await;
        }
    }

    fn check_block(
        &self,
        response: NetworkResponse,
        index: u64,
        file_len: u64,
    ) -> Result<Vec<u8>, String> {
        let start = index * BLOCK_BYTES;
        if response.status != 206 || range_of(&response) != Some((start, file_len)) {
            return Err(format!(
                "the server answered a range at byte {start} with status {} and another range",
                response.status
            ));
        }
        block_of(response, index, file_len)
    }
}

/// Check that `response` holds the full block `index` of a file of `file_len` bytes.
fn block_of(response: NetworkResponse, index: u64, file_len: u64) -> Result<Vec<u8>, String> {
    let expected = file_len
        .saturating_sub(index * BLOCK_BYTES)
        .min(BLOCK_BYTES);
    if response.body.len() as u64 == expected {
        return Ok(response.body);
    }
    Err(format!(
        "the server sent {} of {expected} bytes of block {index}",
        response.body.len()
    ))
}

/// First byte and file length from `Content-Range: bytes 0-99/1234`.
fn range_of(response: &NetworkResponse) -> Option<(u64, u64)> {
    let value = response
        .headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-range"))
        .map(|(_, value)| value.trim())?;
    let (unit, range) = value.split_once(' ')?;
    let (span, len) = range.trim().split_once('/')?;
    let (start, _) = span.split_once('-')?;
    unit.eq_ignore_ascii_case("bytes")
        .then_some((start.trim().parse().ok()?, len.trim().parse().ok()?))
}

fn piece(bytes: &[u8], offset: u64, len: usize) -> Vec<u8> {
    let start = usize::try_from(offset).map_or(bytes.len(), |start| start.min(bytes.len()));
    bytes[start..bytes.len().min(start.saturating_add(len))].to_vec()
}

#[cfg(test)]
#[path = "media_file_tests.rs"]
mod tests;
