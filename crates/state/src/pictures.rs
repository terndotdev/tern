use tern_core::Unique;

/// A picture that the window holds for the state, such as the preview of a file attached to
/// an answer. The window drops the ones that [`State::pictures`](super::State::pictures) no
/// longer names as an update ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PictureId(Unique);

impl PictureId {
    pub fn fresh() -> Self {
        Self(Unique::fresh())
    }
}
