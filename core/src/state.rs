//! Reading and writing save states' fields: the media crate's coder, and
//! what a device's `load` needs besides.

pub use arc_media::state::{StateError, StateReader as Reader, StateWriter as Writer};

pub type StateResult<T> = Result<T, StateError>;

pub fn corrupt<T>(why: impl Into<String>) -> StateResult<T> {
    Err(StateError(why.into()))
}

/// Sizes and indices, which a damaged file mustn't put out of range.
pub trait ReadIndex {
    /// Saved as an `i64`.
    fn index(&mut self, limit: usize, what: &str) -> StateResult<usize>;
    /// Saved as a `u32`.
    fn index32(&mut self, limit: usize, what: &str) -> StateResult<usize>;
}

impl ReadIndex for Reader<'_> {
    fn index(&mut self, limit: usize, what: &str) -> StateResult<usize> {
        let v = self.i64()?;
        match usize::try_from(v) {
            Ok(v) if v <= limit => Ok(v),
            _ => corrupt(format!("{what} {v}")),
        }
    }

    fn index32(&mut self, limit: usize, what: &str) -> StateResult<usize> {
        let v = self.u32()? as usize;
        if v > limit { corrupt(format!("{what} {v}")) } else { Ok(v) }
    }
}
