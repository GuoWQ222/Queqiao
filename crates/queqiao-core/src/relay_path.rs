//! Optional extensions to the directional TURN allocation. The original connection owns
//! the allocation; an authenticated second connection only carries ChannelData.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum TcpPath {
    #[default]
    Primary = 0,
    Alternate = 1,
    Both = 2,
    Four = 3,
}

impl TcpPath {
    pub fn decode(bytes: Option<&[u8]>) -> Self {
        match bytes {
            Some([1]) => Self::Alternate,
            Some([2]) => Self::Both,
            Some([3]) => Self::Four,
            _ => Self::Primary,
        }
    }

    pub fn extra_count(self) -> usize {
        match self {
            Self::Primary => 0,
            Self::Alternate | Self::Both => 1,
            Self::Four => 3,
        }
    }

    pub fn extra_index(self, sequence: u64) -> Option<usize> {
        match self {
            Self::Alternate => Some(0),
            Self::Both if sequence % 2 == 1 => Some(0),
            Self::Four => (sequence as usize % 4).checked_sub(1),
            _ => None,
        }
    }
}

#[derive(Default, Debug, Clone, Copy)]
pub struct Traffic {
    pub upload: u64,
    pub download: u64,
    pub queued: u64,
}

impl Traffic {
    pub fn encode(self) -> [u8; 24] {
        let mut bytes = [0; 24];
        bytes[..8].copy_from_slice(&self.upload.to_be_bytes());
        bytes[8..16].copy_from_slice(&self.download.to_be_bytes());
        bytes[16..].copy_from_slice(&self.queued.to_be_bytes());
        bytes
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let bytes: &[u8; 24] = bytes.try_into().ok()?;
        Some(Self {
            upload: u64::from_be_bytes(bytes[..8].try_into().ok()?),
            download: u64::from_be_bytes(bytes[8..16].try_into().ok()?),
            queued: u64::from_be_bytes(bytes[16..].try_into().ok()?),
        })
    }
}

/// Only independently framed RTP, repair and file packets may be striped. Keep ICE,
/// DTLS, RTCP and TURN control on their established path.
pub fn bulk(payload: &[u8]) -> bool {
    matches!(payload.first(), Some(0xfb | 0xfc))
        || (payload.len() >= 12 && payload[0] >> 6 == 2 && !(192..=223).contains(&payload[1]))
}

#[cfg(any(target_os = "linux", target_os = "android"))]
pub fn try_bbr(socket: &impl std::os::fd::AsRawFd) -> bool {
    // TCP_CONGESTION changes only this socket. A missing or disallowed provider leaves its default.
    unsafe {
        libc::setsockopt(
            socket.as_raw_fd(),
            libc::IPPROTO_TCP,
            libc::TCP_CONGESTION,
            c"bbr".as_ptr().cast(),
            3,
        ) == 0
    }
}
