use tern_core::Unique;

/// One following of a server, from when the window starts it until it lets go. A
/// server paired again gets another, so what the one before still sends reaches
/// nobody. A connection that drops and comes back by itself keeps its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ServerId(Unique);

impl ServerId {
    pub fn fresh() -> Self {
        Self(Unique::fresh())
    }
}
