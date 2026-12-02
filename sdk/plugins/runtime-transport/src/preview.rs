//! Framing and limits shared by the isolated helper and its supervisor.

use crate::{
    COMPONENT_HEADER, MAX_MODULE_BYTES, Outcome, decode,
    histogram::{FRAME_BYTES, RgbHistogram},
};
use std::{future::Future, io, pin::Pin};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// Header identifying the mediated form of the request.
pub const MODE: [u8; 4] = *b"MPR1";
/// Mediated request carrying a Component Model binary.
pub const COMPONENT_MODE: [u8; 4] = *b"MPC1";
const HISTOGRAM_MODE: [u8; 4] = *b"MPC2";
/// Child message announcing its terminal outcome.
pub const FINISHED: u8 = 0;
/// Child message requesting one range.
pub const READ: u8 = 1;
/// Terminal component signature with eight bytes of inline payload.
pub const COMPONENT_RESULT: u8 = 2;
/// Terminal message carrying a fixed-width histogram frame.
pub const HISTOGRAM_RESULT: u8 = 3;
/// Host reply announcing exactly the requested bytes.
pub const READ_OK: u8 = 0;
pub(crate) const MAX_BYTES: u32 = 1024 * 1024;
pub(crate) const MAX_CHUNK: u32 = 64 * 1024;
const MAX_CALLS: u32 = 32;

/// Selects the entry point and result format before any guest execution.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PreviewMode {
    Core,
    Signature,
    Histogram,
}

impl PreviewMode {
    pub(crate) fn for_module(module: &[u8]) -> Self {
        if module.starts_with(COMPONENT_HEADER) {
            Self::Signature
        } else {
            Self::Core
        }
    }

    /// Resolves a mediated request header. Other headers retain the core probe framing.
    pub fn from_header(header: [u8; 4]) -> Option<Self> {
        match header {
            MODE => Some(Self::Core),
            COMPONENT_MODE => Some(Self::Signature),
            HISTOGRAM_MODE => Some(Self::Histogram),
            _ => None,
        }
    }

    fn header(self) -> [u8; 4] {
        match self {
            Self::Core => MODE,
            Self::Signature => COMPONENT_MODE,
            Self::Histogram => HISTOGRAM_MODE,
        }
    }
}

/// Range for the single preview selected by the host for this attempt.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct PreviewRead {
    pub offset: u32,
    pub length: u32,
}

/// Mediates sequential reads on the host executor, including across thread handoffs.
pub trait PreviewBroker: Send {
    /// Produces exactly the requested bytes or aborts the exchange with an error.
    fn read(&mut self, request: PreviewRead) -> impl Future<Output = io::Result<Vec<u8>>> + Send;
}

impl<Read, Reply> PreviewBroker for Read
where
    Read: FnMut(PreviewRead) -> Reply + Send,
    Reply: Future<Output = io::Result<Vec<u8>>> + Send,
{
    fn read(&mut self, request: PreviewRead) -> impl Future<Output = io::Result<Vec<u8>>> + Send {
        self(request)
    }
}

type BorrowedRead<'a> = Pin<Box<dyn Future<Output = io::Result<Vec<u8>>> + Send + 'a>>;

/// Adapts a broker that borrows mutable fixture or host state until one read finishes.
pub fn with_state<State: Send, Read>(state: State, read: Read) -> impl PreviewBroker
where
    Read: for<'a> FnMut(&'a mut State, PreviewRead) -> BorrowedRead<'a> + Send,
{
    struct StatefulBroker<State, Read>(State, Read);

    impl<State: Send, Read> PreviewBroker for StatefulBroker<State, Read>
    where
        Read: for<'a> FnMut(&'a mut State, PreviewRead) -> BorrowedRead<'a> + Send,
    {
        fn read(
            &mut self,
            request: PreviewRead,
        ) -> impl Future<Output = io::Result<Vec<u8>>> + Send {
            (self.1)(&mut self.0, request)
        }
    }

    StatefulBroker(state, read)
}

impl PreviewRead {
    pub(crate) fn from_frame(frame: [u8; 8]) -> Self {
        let [a, b, c, d, e, f, g, h] = frame;
        Self {
            offset: u32::from_le_bytes([a, b, c, d]),
            length: u32::from_le_bytes([e, f, g, h]),
        }
    }

    /// Encodes the range in the child-to-host read frame.
    pub fn frame(self) -> [u8; 8] {
        let mut frame = [0; 8];
        frame[..4].copy_from_slice(&self.offset.to_le_bytes());
        frame[4..].copy_from_slice(&self.length.to_le_bytes());
        frame
    }

    /// Checks the range against the offered byte count and per-request cap.
    pub fn fits(self, byte_count: u32) -> bool {
        (1..=MAX_CHUNK).contains(&self.length)
            && self
                .offset
                .checked_add(self.length)
                .is_some_and(|end| end <= byte_count)
    }
}

/// Bounds both the number of calls and aggregate bytes in one attempt.
pub struct PreviewBudget {
    byte_count: u32,
    calls: u32,
    bytes: u32,
}

impl PreviewBudget {
    /// Creates a budget for an offered preview.
    ///
    /// # Errors
    /// Rejects empty or oversized offers.
    pub fn new(byte_count: u32) -> io::Result<Self> {
        if !(1..=MAX_BYTES).contains(&byte_count) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid preview size",
            ));
        }
        Ok(Self {
            byte_count,
            calls: 0,
            bytes: 0,
        })
    }

    /// Reserves one request before consulting the host or writing to the pipe.
    ///
    /// # Errors
    /// Rejects invalid ranges and exhausted budgets.
    pub fn reserve(&mut self, read: PreviewRead) -> io::Result<()> {
        if !read.fits(self.byte_count)
            || self.calls >= MAX_CALLS
            || self.bytes + read.length > MAX_BYTES
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid or exhausted preview read",
            ));
        }
        self.calls += 1;
        self.bytes += read.length;
        Ok(())
    }
}

/// Exchanges a preview request over an already supervised helper's two pipes.
///
/// The caller owns the process deadline, termination and exit-status check.
///
/// # Errors
/// Rejects malformed messages, broken pipes and unavailable or invalid broker replies.
pub async fn exchange(
    mut input: impl AsyncWrite + Unpin,
    mut output: impl AsyncRead + Unpin,
    module: &[u8],
    byte_count: u32,
    mode: PreviewMode,
    mut broker: impl PreviewBroker,
) -> io::Result<Outcome> {
    let mut budget = PreviewBudget::new(byte_count)?;
    if module.len() > MAX_MODULE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "oversized module",
        ));
    }
    let component = mode != PreviewMode::Core;
    if component != module.starts_with(COMPONENT_HEADER) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "module header does not match preview ABI",
        ));
    }
    input.write_all(&mode.header()).await?;
    input
        .write_all(&(module.len() as u32).to_le_bytes())
        .await?;
    input.write_all(&byte_count.to_le_bytes()).await?;
    input.write_all(module).await?;
    input.flush().await?;

    let terminal = loop {
        match output.read_u8().await? {
            FINISHED => {
                drop(input);
                let mut reply = [0; 5];
                output.read_exact(&mut reply).await?;
                break decode(reply, component).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "invalid child outcome")
                })?;
            }
            COMPONENT_RESULT if mode == PreviewMode::Signature => {
                drop(input);
                let mut signature = [0; 8];
                output.read_exact(&mut signature).await?;
                break Outcome::ComponentCompleted(signature);
            }
            HISTOGRAM_RESULT if mode == PreviewMode::Histogram => {
                drop(input);
                let mut frame = [0; FRAME_BYTES];
                output.read_exact(&mut frame).await?;
                break Outcome::HistogramCompleted(Box::new(RgbHistogram::from_frame(&frame)?));
            }
            READ => {
                let mut frame = [0; 8];
                output.read_exact(&mut frame).await?;
                let request = PreviewRead::from_frame(frame);
                budget.reserve(request)?;
                let bytes = broker.read(request).await?;
                if bytes.len() != request.length as usize {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "incorrect preview reply length",
                    ));
                }
                input.write_all(&[READ_OK]).await?;
                input.write_all(&bytes).await?;
                input.flush().await?;
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "unknown helper message",
                ));
            }
        }
    };
    ensure_eof(&mut output).await?;
    Ok(terminal)
}

pub(crate) async fn ensure_eof(output: &mut (impl AsyncRead + Unpin)) -> io::Result<()> {
    if output.read(&mut [0]).await? != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unexpected child output",
        ));
    }
    Ok(())
}
