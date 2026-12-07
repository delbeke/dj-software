//! Messages shared by every block. A block is defined by these messages, not
//! by the language it is written in. The host refuses a peer whose protocol
//! version does not match.

/// Bump this when a message changes shape in a way an old peer would misread.
pub const PROTOCOL_VERSION: u32 = 1;

/// What a block is. Sent in the handshake so the host knows which role the
/// peer is taking over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockKind {
    Host,
    Engine,
    Library,
    Analyser,
    Controllers,
    Show,
    Ui,
}

/// First message in either direction. In-process blocks use the same struct
/// as external ones, so the check is identical.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Handshake {
    pub version: u32,
    pub block: BlockKind,
}

impl Handshake {
    pub fn new(block: BlockKind) -> Self {
        Self {
            version: PROTOCOL_VERSION,
            block,
        }
    }

    /// Two peers can talk when they speak the same version. The role is not
    /// part of compatibility: a library does not have to be the same kind as
    /// the engine it answers.
    pub fn is_compatible(self, other: Handshake) -> bool {
        self.version == other.version
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_peer_on_the_same_version_is_accepted() {
        let host = Handshake::new(BlockKind::Host);
        let library = Handshake::new(BlockKind::Library);
        assert!(host.is_compatible(library));
    }

    #[test]
    fn a_peer_on_another_version_is_refused() {
        let host = Handshake::new(BlockKind::Host);
        let old = Handshake {
            version: PROTOCOL_VERSION + 1,
            block: BlockKind::Analyser,
        };
        assert!(!host.is_compatible(old));
    }
}
